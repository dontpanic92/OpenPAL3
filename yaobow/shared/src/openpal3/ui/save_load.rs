use crosscom::ComRc;
use radiance::input::Key;
use radiance_scripting::comdef::services::IInputService;

use super::canvas::{Canvas, Pointer, two, variant};
use crate::openpal3::comdef::{IPal3MenuState, IPal3SaveSlots};

const ROOT: &str = "ui/GameMainUI/System/";

#[derive(Clone, Copy, Default)]
pub(super) struct BrowserKeys {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub confirm: bool,
    pub space: bool,
    pub page_up: bool,
    pub page_down: bool,
    pub cancel: bool,
    pub tab: bool,
}

impl BrowserKeys {
    pub fn read(input: &ComRc<IInputService>) -> Self {
        Self {
            up: input.key_pressed(Key::Up as i32),
            down: input.key_pressed(Key::Down as i32),
            left: input.key_pressed(Key::Left as i32),
            right: input.key_pressed(Key::Right as i32),
            confirm: input.key_pressed(Key::Enter as i32),
            space: input.key_pressed(Key::Space as i32),
            page_up: input.key_pressed(Key::PageUp as i32),
            page_down: input.key_pressed(Key::PageDown as i32),
            cancel: input.key_pressed(Key::Escape as i32),
            tab: input.key_pressed(Key::Tab as i32),
        }
    }
}

pub(super) struct Browser {
    pub slots: Option<ComRc<IPal3SaveSlots>>,
    pub saving: bool,
    pub confirmation: i32,
    pub feedback: String,
    first: i32,
    held: i32,
    selected: i32,
    pal3: bool,
    click_cycle: i32,
    released_at: Option<i32>,
    notice: bool,
    pub keys: BrowserKeys,
    scroll_value: f32,
    scroll_previous: i32,
    scroll_step: i32,
    scroll_grab: f64,
    deleting: bool,
    pub delete_requested: i32,
}

impl Default for Browser {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Browser {
    pub fn new(pal3: bool) -> Self {
        Self {
            slots: None,
            saving: false,
            confirmation: 0,
            feedback: String::new(),
            first: 0,
            held: -1,
            selected: 1,
            pal3,
            click_cycle: 0,
            released_at: None,
            notice: false,
            keys: BrowserKeys::default(),
            scroll_value: 0.,
            scroll_previous: 0,
            scroll_step: 0,
            scroll_grab: 0.,
            deleting: false,
            delete_requested: 0,
        }
    }

    pub fn begin(&mut self, slots: ComRc<IPal3SaveSlots>, saving: bool) {
        let selected = slots.selected_slot().clamp(1, slots.slot_count().max(1));
        self.slots = Some(slots);
        self.saving = saving;
        self.first = 0;
        self.held = -1;
        self.confirmation = 0;
        self.notice = false;
        self.deleting = false;
        self.delete_requested = 0;
        self.keys = BrowserKeys::default();
        self.feedback.clear();
        self.selected = selected;
        self.reset_clicks();
        self.first = (selected - 5).max(0);
        self.scroll_step = self.first;
        self.scroll_previous =
            if self.first >= self.slots.as_ref().map_or(0, |s| s.slot_count() - 5) {
                self.scroll_range()
            } else {
                self.first * 92
            };
        self.scroll_value = self.scroll_previous as f32;
        if !self.pal3 {
            self.scroll_value = self.first as f32;
        }
    }

    pub fn is_modal(&self) -> bool {
        self.confirmation > 0 || self.notice
    }

    fn activate(&mut self, slot: i32) {
        let Some(slots) = &self.slots else {
            return;
        };
        if !(1..=slots.slot_count()).contains(&slot) {
            return;
        }
        self.feedback.clear();
        self.deleting = false;
        if !self.saving && slots.status(slot) != 1 {
            self.notice = true;
            self.feedback = if slots.status(slot) == 0 {
                "空存档"
            } else {
                "存档损坏或不完整"
            }
            .into();
        } else {
            self.confirmation = slot;
        }
        self.held = -1;
        self.reset_clicks();
    }

    fn scroll_range(&self) -> i32 {
        let count = self.slots.as_ref().map_or(0, |slots| slots.slot_count());
        ((count - 4) * 92 - 28).max(0)
    }

    fn scroll_rows(&mut self, delta: i32) {
        let maximum = self
            .slots
            .as_ref()
            .map_or(0, |s| (s.slot_count() - 5).max(0));
        self.first = (self.first + delta).clamp(0, maximum);
        self.scroll_step = (self.scroll_step + delta).clamp(0, maximum + 1);
        self.scroll_previous = (self.scroll_step * 92 - 28).clamp(0, self.scroll_range());
        self.scroll_value = self.scroll_previous as f32;
    }

    fn drag_scroll(&mut self, value: f32) {
        self.scroll_value = value.clamp(0., self.scroll_range() as f32);
        let value = self.scroll_value as i32;
        let maximum = self
            .slots
            .as_ref()
            .map_or(0, |s| (s.slot_count() - 5).max(0));
        // PAL3 0x4568f6: one row per callback, with direction-dependent
        // thresholds. A large pointer jump is not an absolute row seek.
        if value > self.scroll_previous && value >= self.scroll_step * 92 {
            self.first = (self.first + 1).min(maximum);
            self.scroll_previous = value;
            self.scroll_step = (self.scroll_step + 1).min(maximum + 5);
        } else if value < self.scroll_previous && value <= (self.scroll_step - 1) * 92 {
            self.first = (self.first - 1).max(0);
            self.scroll_previous = value;
            self.scroll_step = (self.scroll_step - 1).max(1);
        }
    }

    fn select_group(&mut self, group: i32) {
        let count = self.slots.as_ref().map_or(1, |s| s.slot_count().max(1));
        self.selected = (group.clamp(0, 9) * 10 + 1).min(count);
        self.first = (self.selected - 1).min((count - 5).max(0));
        self.scroll_value = self.first as f32;
        self.held = -1;
    }

    fn paint_pal3a(&mut self, c: &Canvas, p: Pointer, interactive: bool) -> i32 {
        let slots = self.slots.clone().unwrap();
        let count = slots.slot_count();
        let maximum = (count - 5).max(0);
        let group = (self.selected - 1) / 10;
        let mut action = 0;
        c.blit("ui/Menu/background.tga", 0., 0., 800., 600.);
        c.blit(&format!("{ROOT}TopBar.tga"), 92., 47., 619., 32.);
        c.blit(&format!("{ROOT}BottomBar.tga"), 83., 520., 632., 28.);
        for i in 0..10 {
            let x = 92. + f64::from(i) * 59.;
            let over = interactive && p.over(x, 42., 60., 42.);
            c.blit(
                &format!(
                    "{ROOT}sz{i}{}.tga",
                    if group == i {
                        "dx"
                    } else if over {
                        "zc"
                    } else {
                        "ys"
                    }
                ),
                x,
                42.,
                60.,
                42.,
            );
            if interactive && p.button(&mut self.held, 200 + i, over) {
                self.select_group(i);
            }
        }
        if interactive && p.over(83., 79., 632., 441.) && self.held != 107 {
            let wheel = c.ui.mouse_wheel();
            if wheel > 0. {
                self.first = (self.first - 1).max(0);
            } else if wheel < 0. {
                self.first = (self.first + 1).min(maximum);
            }
            self.scroll_value = self.first as f32;
        }
        let thumb_y = 96. + 385. * f64::from(self.scroll_value) / f64::from(maximum.max(1));
        let over_thumb = interactive && p.over(686., thumb_y, 22., 26.);
        if over_thumb && p.press && self.click_cycle == 1 {
            self.held = 107;
            self.scroll_grab = p.y - thumb_y;
        }
        if interactive && self.held == 107 && p.down {
            self.first = (((p.y - self.scroll_grab - 96.) / 385.).clamp(0., 1.)
                * f64::from(maximum))
            .round() as i32;
            self.scroll_value = self.first as f32;
        }
        c.blit(
            &format!(
                "ui/GameMainUI/Communal/Scroll/scrollbar{}.tga",
                variant(over_thumb, self.held == 107 && p.down)
            ),
            686.,
            96. + 385. * f64::from(self.scroll_value) / f64::from(maximum.max(1)),
            22.,
            26.,
        );
        if interactive
            && self.held == -1
            && p.press
            && self.click_cycle == 1
            && p.over(83., 79., 598., 441.)
        {
            self.selected = (self.first + ((p.y - 79.) / 88.).floor() as i32 + 1).min(count);
        }
        c.clip([83., 79., 681., 520.], |c| {
            for row in 0..5 {
                let slot = self.first + row + 1;
                if slot > count {
                    continue;
                }
                let y = 79. + f64::from(row) * 88.;
                let selected = slot == self.selected;
                c.blit(
                    &format!(
                        "ui/GameMainUI/Communal/Note{}.tga",
                        if selected { 2 } else { 0 }
                    ),
                    83.,
                    y,
                    598.,
                    89.,
                );
                c.system_text(80., y + 27., &slot.to_string(), selected);
                if slots.status(slot) == 1 {
                    let mut member = 0;
                    for i in 0..5 {
                        let role = slots.member_role(slot, i);
                        if !(0..5).contains(&role) {
                            continue;
                        }
                        let x = 106. + f64::from(member) * 64.;
                        c.blit(
                            &format!(
                                "{ROOT}{}{}.tga",
                                ["jt", "xj", "lk", "zx", "cq"][role as usize],
                                if selected { "dk" } else { "" }
                            ),
                            x,
                            y + 14.,
                            64.,
                            64.,
                        );
                        c.system_text(
                            x,
                            y + 64.,
                            &slots.role_level(slot, role).to_string(),
                            selected,
                        );
                        member += 1;
                    }
                    let seconds = slots.play_seconds(slot);
                    c.system_text(
                        380.,
                        y + 6.,
                        &format!(
                            "{}:{}:{}",
                            two(seconds / 3600),
                            two(seconds / 60 % 60),
                            two(seconds % 60)
                        ),
                        selected,
                    );
                    c.system_text(380., y + 29., &slots.scene(slot), selected);
                    c.system_text(
                        380.,
                        y + 52.,
                        &format!("金钱 {}", slots.money(slot)),
                        selected,
                    );
                    if selected {
                        c.sprite(
                            slots.thumbnail(slot).as_ref(),
                            [569., y + 5., 674., y + 84.],
                        );
                    }
                } else {
                    c.system_text(
                        380.,
                        y + 29.,
                        if slots.status(slot) == 0 {
                            "空存档"
                        } else {
                            "存档损坏或不完整"
                        },
                        selected,
                    );
                }
            }
        });
        let enabled = self.selected < 99 && slots.status(self.selected) == 1;
        for (id, x, name) in [(109, 98., "load"), (110, 548., "scjd")] {
            let over = interactive && enabled && p.over(x, 523., 118., 33.);
            c.blit(
                &format!(
                    "{ROOT}{name}{}.tga",
                    if !enabled { "3" } else { variant(over, p.down) }
                ),
                x,
                523.,
                118.,
                33.,
            );
            if interactive && p.button(&mut self.held, id, over) {
                self.activate(self.selected);
                self.deleting = id == 110;
            }
        }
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
        if !self.feedback.is_empty() && !self.is_modal() {
            c.system_text(240., 555., &self.feedback, false);
        }
        action
    }

    fn reset_clicks(&mut self) {
        self.click_cycle = 0;
        self.released_at = None;
    }

    fn tick_clicks(&mut self, now: i32, p: Pointer) {
        // PAL3 0x402a90: the cycle expires after >100ms of released input,
        // not 100ms between presses; holding the first press does not expire it.
        if !p.down {
            if p.release {
                self.released_at = Some(now);
            } else if self
                .released_at
                .is_some_and(|t| (now.wrapping_sub(t) & i32::MAX) > 100)
            {
                self.click_cycle = 0;
            }
        } else if p.press {
            self.click_cycle = if self.click_cycle == 0 { 1 } else { 2 };
        }
    }

    pub fn paint(&mut self, c: &Canvas, standalone: bool, p: Pointer, blocked: bool) -> i32 {
        let Some(slots) = self.slots.clone() else {
            return 0;
        };
        let dx = if standalone { 68. } else { 0. };
        let top = if standalone { 62. } else { 40. };
        let bottom = if standalone { 526. } else { 500. };
        let keys = std::mem::take(&mut self.keys);
        let confirm_modal = keys.confirm || (!self.pal3 && keys.space);
        let was_modal = self.is_modal();
        let mut action = 0;
        let mut consumed = false;
        if !blocked {
            if was_modal {
                if confirm_modal || (keys.cancel && !self.notice) {
                    if confirm_modal && !self.notice {
                        if self.deleting {
                            self.delete_requested = self.confirmation;
                        } else {
                            action = self.confirmation;
                        }
                    }
                    self.confirmation = 0;
                    self.notice = false;
                    self.feedback.clear();
                    self.held = -1;
                }
                consumed = confirm_modal || keys.cancel;
            } else if keys.cancel {
                action = -1;
                consumed = true;
            } else {
                if keys.down || keys.up {
                    self.selected = (self.selected + if keys.down { 1 } else { -1 })
                        .clamp(1, slots.slot_count().max(1));
                    if self.selected > self.first + 5 {
                        if self.pal3 {
                            self.scroll_rows(1);
                        } else {
                            self.first = (self.first + 1).min((slots.slot_count() - 5).max(0));
                        }
                    } else if self.selected <= self.first {
                        if self.pal3 {
                            self.scroll_rows(-1);
                        } else {
                            self.first = (self.first - 1).max(0);
                        }
                    }
                    if !self.pal3 {
                        self.scroll_value = self.first as f32;
                    }
                } else if !self.pal3 && (keys.left || keys.right) {
                    self.select_group((self.selected - 1) / 10 + if keys.left { -1 } else { 1 });
                } else if self.pal3 && keys.confirm {
                    self.activate(self.selected);
                    consumed = true;
                }
            }
        }
        let modal = self.is_modal();
        let interactive = !modal && !was_modal && !blocked && !consumed;
        if interactive {
            self.tick_clicks(c.ui.time_milliseconds(), p);
        } else {
            self.reset_clicks();
        }
        if blocked {
            self.held = -1;
        }
        c.clip([0., 0., 800., 600.], |c| {
            if !self.pal3 {
                let pointer_action = self.paint_pal3a(c, p, interactive);
                if pointer_action != 0 {
                    action = pointer_action;
                }
                return;
            }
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
                    self.scroll_rows(-1);
                }
                if wheel < 0. {
                    self.scroll_rows(1);
                }
            }
            let uy = if standalone { 62. } else { 38. };
            let dy = if standalone { 527. } else { 503. };
            let up = interactive && p.over(634. + dx, uy, 25., 28.);
            let down = interactive && p.over(634. + dx, dy, 25., 28.);
            if interactive && p.button(&mut self.held, 102, up) {
                self.scroll_rows(-1);
            }
            if interactive && p.button(&mut self.held, 103, down) {
                self.scroll_rows(1);
            }
            self.first = self.first.clamp(0, maximum);
            if self.pal3 {
                let track_top = uy + 28.;
                let travel = dy - track_top - 28.;
                let ratio = self.scroll_range() as f32 / travel as f32;
                let thumb_top = (track_top
                    + f64::from(if ratio > 0. {
                        self.scroll_value / ratio
                    } else {
                        0.
                    }))
                .trunc();
                if interactive
                    && p.press
                    && self.click_cycle == 1
                    && p.over(634. + dx, thumb_top, 26., 28.)
                {
                    self.held = 107;
                    self.scroll_grab = p.y - thumb_top;
                }
                if interactive && self.held == 107 && p.down {
                    self.drag_scroll(((p.y - track_top - self.scroll_grab) as f32) * ratio);
                }
                let thumb_top = (track_top
                    + f64::from(if ratio > 0. {
                        self.scroll_value / ratio
                    } else {
                        0.
                    }))
                .trunc();
                c.blit(&format!("{ROOT}hdt.tga"), 634. + dx, thumb_top, 26., 28.);
            }
            if self.pal3 && interactive && p.press && self.click_cycle == 1 {
                let row = ((p.y - top) / 92.).floor() as i32;
                let slot = self.first + row + 1;
                if p.over(12. + dx, top, 609., bottom - top)
                    && (0..5).contains(&row)
                    && slot <= slots.slot_count()
                {
                    self.selected = slot;
                }
            }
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
                    let over =
                        interactive && self.held != 107 && p.over(x, y, 609., 92.) && p.y < bottom;
                    let status = slots.status(slot);
                    let enabled = self.saving || status == 1;
                    c.blit(
                        &format!(
                            "{ROOT}Note{}.tga",
                            if self.pal3 && self.selected == slot {
                                "2"
                            } else if self.pal3 {
                                "0"
                            } else {
                                variant(enabled && over, p.down)
                            }
                        ),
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
                        if !self.pal3 && over {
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
                    let activate = if self.pal3 {
                        over && p.press && self.click_cycle == 2
                    } else {
                        interactive && enabled && p.button(&mut self.held, slot, over)
                    };
                    if activate {
                        if self.pal3 {
                            self.activate(slot);
                        } else if self.saving && status != 0 {
                            self.confirmation = slot;
                            self.held = -1;
                            self.reset_clicks();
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
        });
        c.clip([0., 0., 800., 600.], |c| {
            if self.notice {
                let over = p.over(359., 277., 90., 26.);
                c.blit(
                    "ui/GameMainUI/MUIDialog/Normal/DlgBackground.tga",
                    250.,
                    200.,
                    308.,
                    109.,
                );
                c.blit(
                    &format!(
                        "ui/GameMainUI/MUIDialog/Normal/Yes{}.tga",
                        variant(over, p.down)
                    ),
                    359.,
                    277.,
                    90.,
                    26.,
                );
                c.text(
                    256.,
                    206.,
                    18.,
                    [219. / 255., 219. / 255., 0., 1.],
                    &format!("\n        {}", self.feedback),
                );
                if was_modal && !blocked && !consumed && p.button(&mut self.held, 108, over) {
                    self.notice = false;
                    self.feedback.clear();
                }
            } else if self.confirmation > 0 {
                let prompt = if self.deleting {
                    "删除存档"
                } else if !self.saving {
                    "读取存档"
                } else if slots.status(self.confirmation) == 0 {
                    "保存到存档"
                } else {
                    "覆盖存档"
                };
                paint_confirmation(c, p, &format!("{prompt} {}？", self.confirmation));
                if was_modal
                    && !blocked
                    && !consumed
                    && p.button(&mut self.held, 105, confirmation_yes(p))
                {
                    if self.deleting {
                        self.delete_requested = self.confirmation;
                    } else {
                        action = self.confirmation;
                    }
                    self.confirmation = 0;
                }
                if was_modal
                    && !blocked
                    && !consumed
                    && p.button(&mut self.held, 106, confirmation_no(p))
                {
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

    struct Slots(i32, i32);
    ComObject_Pal3SaveSlots!(super::Slots);

    impl IPal3SaveSlotsImpl for Slots {
        fn selected_slot(&self) -> i32 {
            self.1
        }
        fn slot_count(&self) -> i32 {
            self.0
        }
        fn status(&self, slot: i32) -> i32 {
            match slot {
                1 | 36 | 98 | 99 => 1,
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
            matches!(slot, 1 | 36 | 98 | 99).then(|| ComRc::from_object(Thumbnail))
        }
    }

    fn frame(c: &Canvas, browser: &mut Browser, x: f64, y: f64, edge: i32) -> i32 {
        browser.paint(
            c,
            false,
            Pointer {
                x,
                y,
                press: edge == 1,
                release: edge == -1,
                down: edge > 0,
            },
            false,
        )
    }

    #[test]
    fn native_browser_selects_on_press_not_hover_and_confirms_loads_and_all_saves() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        let slots = ComRc::<IPal3SaveSlots>::from_object(Slots(36, 1));
        browser.begin(slots.clone(), false);
        recorder.calls.borrow_mut().clear();
        frame(&c, &mut browser, 100., 230., 0);
        assert_eq!(browser.selected, 1, "hover must not change the preview");
        assert!(recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: -12345,
                ..
            }
        )));
        recorder.calls.borrow_mut().clear();
        frame(&c, &mut browser, 100., 230., 1);
        assert_eq!(browser.selected, 3, "empty rows can be selected");
        assert!(!recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: -12345,
                ..
            }
        )));
        assert_eq!(browser.confirmation, 0);
        frame(&c, &mut browser, 100., 230., -1);
        frame(&c, &mut browser, 100., 230., 1);
        assert_eq!(browser.confirmation, 0);
        assert!(!browser.feedback.is_empty(), "bad loads report feedback");

        for (saving, slot) in [(false, 1), (true, 1), (true, 2), (true, 3)] {
            browser.begin(slots.clone(), saving);
            let y = 50. + f64::from(slot - 1) * 92.;
            assert_eq!(frame(&c, &mut browser, 100., y, 1), 0);
            assert_eq!(browser.selected, slot);
            assert_eq!(browser.confirmation, 0, "single press only selects");
            assert_eq!(frame(&c, &mut browser, 0., 0., -1), 0);
            assert_eq!(frame(&c, &mut browser, 100., y, 1), 0);
            assert_eq!(browser.confirmation, slot);
            frame(&c, &mut browser, 100., y, -1);
            recorder.set_mouse_wheel(-1.);
            frame(&c, &mut browser, 100., 230., 1);
            frame(&c, &mut browser, 100., 230., -1);
            assert_eq!(browser.first, 0, "modal blocks background input");
            assert_eq!(browser.confirmation, slot);
            recorder.set_mouse_wheel(0.);
            assert_eq!(frame(&c, &mut browser, 320., 290., 1), 0);
            assert_eq!(frame(&c, &mut browser, 320., 290., -1), slot);
            assert_eq!(browser.confirmation, 0);
            assert_eq!(frame(&c, &mut browser, 320., 290., -1), 0);
            frame(&c, &mut browser, 100., y, 1);
            assert_eq!(browser.confirmation, 0, "modal resets the click cycle");
        }
    }

    #[test]
    fn native_browser_click_cycle_uses_released_idle_strict_boundary_and_wrapping_clock() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        for start in [10_i32, i32::MAX - 1050] {
            for held in [1, 1000] {
                for idle in [100, 101] {
                    let mut browser = Browser::default();
                    browser.begin(ComRc::from_object(Slots(36, 1)), false);
                    recorder.time_milliseconds.set(start);
                    frame(&c, &mut browser, 100., 50., 1);
                    recorder.time_milliseconds.set(start + held);
                    frame(&c, &mut browser, 100., 50., 2);
                    assert_eq!(browser.confirmation, 0, "holding is not a second press");
                    let released = start + held + 1;
                    recorder.time_milliseconds.set(released);
                    frame(&c, &mut browser, 100., 50., -1);
                    recorder
                        .time_milliseconds
                        .set(released.wrapping_add(idle) & i32::MAX);
                    frame(&c, &mut browser, 100., 50., 0);
                    frame(&c, &mut browser, 100., 50., 1);
                    assert_eq!(
                        browser.confirmation,
                        i32::from(idle == 100),
                        "start={start}, held={held}, idle={idle}"
                    );
                }
            }
        }
    }

    #[test]
    fn native_browser_arrows_scroll_one_row_and_cancel_consumes_its_release() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        for first in 1..=31 {
            frame(&c, &mut browser, 645., 515., 1);
            frame(&c, &mut browser, 645., 515., -1);
            assert_eq!(browser.first, first);
        }
        frame(&c, &mut browser, 645., 515., 1);
        frame(&c, &mut browser, 645., 515., -1);
        assert_eq!(browser.first, 31);
        frame(&c, &mut browser, 100., 430., 1);
        assert_eq!(browser.confirmation, 36);
        frame(&c, &mut browser, 100., 430., -1);
        frame(&c, &mut browser, 480., 290., 1);
        assert_eq!(frame(&c, &mut browser, 480., 290., -1), 0);
        assert_eq!(browser.confirmation, 0);
        assert_eq!(frame(&c, &mut browser, 480., 290., -1), 0);
        assert_eq!(browser.selected, 1, "activation is separate from selection");
        frame(&c, &mut browser, 645., 50., 1);
        frame(&c, &mut browser, 645., 50., -1);
        assert_eq!(browser.first, 30);
    }

    #[test]
    fn pal3a_rows_only_select_and_explicit_actions_confirm_before_loading_or_deleting() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        let click = |browser: &mut Browser, x, y| {
            assert_eq!(frame(&c, browser, x, y, 1), 0);
            frame(&c, browser, x, y, -1)
        };
        frame(&c, &mut browser, 100., 260., 0);
        assert_eq!(browser.selected, 1, "hover does not select");
        click(&mut browser, 100., 260.);
        assert_eq!(browser.selected, 3, "empty slots can be selected");
        click(&mut browser, 100., 100.);
        assert_eq!(browser.selected, 3, "only the first click cycle selects");
        recorder.time_milliseconds.set(101);
        frame(&c, &mut browser, 0., 0., 0);
        click(&mut browser, 100., 100.);
        click(&mut browser, 100., 100.);
        assert_eq!(browser.selected, 1);
        assert_eq!(browser.confirmation, 0);
        browser.keys.confirm = true;
        assert_eq!(
            frame(&c, &mut browser, 0., 0., 0),
            0,
            "Enter is not a PAL3A load shortcut"
        );
        assert_eq!(browser.confirmation, 0);
        assert_eq!(click(&mut browser, 150., 540.), 0);
        assert_eq!(browser.confirmation, 1);
        assert_eq!(click(&mut browser, 320., 290.), 1);
        assert_eq!(click(&mut browser, 600., 540.), 0);
        assert!(browser.deleting);
        click(&mut browser, 480., 290.);
        assert_eq!(
            browser.delete_requested, 0,
            "cancel never requests deletion"
        );
        click(&mut browser, 600., 540.);
        assert_eq!(click(&mut browser, 320., 290.), 0);
        assert_eq!(
            browser.delete_requested, 1,
            "deletion is distinct from loading"
        );
        assert_eq!(browser.confirmation, 0);
    }

    #[test]
    fn pal3a_groups_reserved_slot_and_absolute_scrollbar_preserve_native_geometry() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(1600, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        frame(&c, &mut browser, 0., 0., 0);
        assert_eq!(browser.first, 0, "a zero wheel does not scroll");
        assert!(recorder.calls.borrow().iter().any(|call| matches!(call,
            UiCall::ImageRect { texture_com_id: -12345, x0, y0, x1, y1, .. }
            if (*x0,*y0,*x1,*y1)==(969.,84.,1074.,163.))));
        for _ in 0..12 {
            browser.keys.right = true;
            frame(&c, &mut browser, 0., 0., 0);
        }
        assert_eq!((browser.selected, browser.first), (91, 90));
        for _ in 0..10 {
            browser.keys.down = true;
            frame(&c, &mut browser, 0., 0., 0);
        }
        assert_eq!((browser.selected, browser.first), (99, 94));
        for x in [150., 600.] {
            frame(&c, &mut browser, x, 540., 1);
            assert_eq!(frame(&c, &mut browser, x, 540., -1), 0);
        }
        assert!(!browser.is_modal());
        browser.keys.left = true;
        frame(&c, &mut browser, 0., 0., 0);
        assert_eq!((browser.selected, browser.first), (81, 80));
        browser.begin(ComRc::from_object(Slots(99, 1)), false);
        frame(&c, &mut browser, 690., 100., 1);
        frame(&c, &mut browser, 690., 485., 2);
        assert_eq!(
            browser.first, 94,
            "PAL3A drag seeks absolutely, unlike PAL3"
        );
        frame(&c, &mut browser, 690., 485., -1);
        frame(&c, &mut browser, 95., 60., 1);
        frame(&c, &mut browser, 95., 60., -1);
        assert_eq!((browser.selected, browser.first), (1, 0));
    }

    #[test]
    fn browser_modal_space_is_pal3a_only_and_never_activates_a_background_row() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        for pal3 in [true, false] {
            let mut browser = Browser::new(pal3);
            browser.begin(
                ComRc::from_object(Slots(if pal3 { 36 } else { 99 }, 1)),
                false,
            );
            browser.keys.space = true;
            assert_eq!(frame(&c, &mut browser, 0., 0., 0), 0);
            assert!(!browser.is_modal(), "Space is not a load shortcut");
            browser.activate(1);
            browser.keys.space = true;
            assert_eq!(frame(&c, &mut browser, 100., 100., 1), i32::from(!pal3));
            assert_eq!(browser.is_modal(), pal3);
            assert_eq!(
                browser.held, -1,
                "modal input must not arm a background control"
            );
            browser.keys.cancel = true;
            frame(&c, &mut browser, 0., 0., 0);
            browser.activate(2);
            browser.keys.space = true;
            browser.keys.cancel = true;
            assert_eq!(frame(&c, &mut browser, 0., 0., 0), 0);
            assert_eq!(browser.notice, pal3, "Escape alone cannot dismiss a notice");
            browser.keys.confirm = true;
            frame(&c, &mut browser, 0., 0., 0);
            browser.activate(1);
            browser.keys.space = true;
            browser.keys.cancel = true;
            assert_eq!(
                frame(&c, &mut browser, 0., 0., 0),
                i32::from(!pal3),
                "PAL3A Space, like Enter, takes priority over Escape"
            );
            assert!(!browser.is_modal());
        }
    }

    #[test]
    fn pal3a_disabled_actions_are_inert_including_a_slot_change_during_a_press() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::new(false);
        for slot in [2, 3, 99] {
            browser.begin(ComRc::from_object(Slots(99, slot)), false);
            for x in [150., 600.] {
                frame(&c, &mut browser, x, 540., 1);
                assert_eq!(frame(&c, &mut browser, x, 540., -1), 0);
                assert!(
                    !browser.is_modal(),
                    "disabled actions must not open a notice"
                );
                assert_eq!(browser.delete_requested, 0);
            }
        }
        for x in [150., 600.] {
            browser.begin(ComRc::from_object(Slots(99, 1)), false);
            frame(&c, &mut browser, x, 540., 1);
            browser.keys.down = true;
            assert_eq!(frame(&c, &mut browser, x, 540., -1), 0);
            assert_eq!(browser.selected, 2);
            assert!(!browser.is_modal());
            assert_eq!(browser.delete_requested, 0);
        }
    }

    #[test]
    fn native_browser_keyboard_routes_modals_before_background_and_restores_last_selection() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 100)), false);
        assert_eq!(
            (browser.selected, browser.first, browser.scroll_value),
            (36, 31, 2916.)
        );
        browser.begin(ComRc::from_object(Slots(36, -1)), false);
        for _ in 0..5 {
            browser.keys.down = true;
            frame(&c, &mut browser, 0., 0., 0);
        }
        assert_eq!((browser.selected, browser.first), (6, 1));
        browser.keys.confirm = true;
        frame(&c, &mut browser, 0., 0., 0);
        assert!(browser.notice);
        recorder.set_mouse_wheel(-1.);
        browser.keys.cancel = true;
        assert_eq!(frame(&c, &mut browser, 100., 200., 1), 0);
        assert!(browser.notice);
        browser.keys.confirm = true;
        frame(&c, &mut browser, 100., 200., -1);
        assert!(!browser.is_modal());
        assert_eq!((browser.selected, browser.first), (6, 1));
        recorder.set_mouse_wheel(0.);
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        browser.keys.confirm = true;
        assert_eq!(frame(&c, &mut browser, 320., 290., 1), 0);
        assert_eq!(
            browser.confirmation, 1,
            "opening Enter must not also accept"
        );
        browser.keys.cancel = true;
        assert_eq!(frame(&c, &mut browser, 320., 290., -1), 0);
        assert!(!browser.is_modal());
        browser.keys.confirm = true;
        frame(&c, &mut browser, 0., 0., 0);
        browser.keys.confirm = true;
        assert_eq!(frame(&c, &mut browser, 0., 0., 0), 1);
        browser.keys.cancel = true;
        assert_eq!(frame(&c, &mut browser, 0., 0., 0), -1);
    }

    #[test]
    fn native_browser_scrollbar_drag_is_direction_quantized_and_modal_cancels_capture() {
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(800, 600);
        let c = Canvas::fitted(&ui, None).unwrap();
        let mut browser = Browser::default();
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        browser.drag_scroll(1000.);
        assert_eq!((browser.first, browser.scroll_step), (1, 1));
        browser.drag_scroll(1000.);
        assert_eq!(
            browser.first, 1,
            "unchanged thumb position is not a fresh callback"
        );
        browser.drag_scroll(1001.);
        assert_eq!((browser.first, browser.scroll_step), (2, 2));
        browser.drag_scroll(999.);
        assert_eq!(
            browser.first, 2,
            "reverse movement must cross the reverse threshold"
        );
        browser.drag_scroll(92.);
        assert_eq!((browser.first, browser.scroll_step), (1, 1));
        browser.drag_scroll(0.);
        assert_eq!(browser.first, 0);
        browser.begin(ComRc::from_object(Slots(36, 1)), false);
        frame(&c, &mut browser, 640., 70., 1);
        assert_eq!(browser.held, 107);
        frame(&c, &mut browser, 100., 400., 2);
        assert_eq!(browser.first, 1, "capture survives leaving the thumb");
        assert_eq!(browser.selected, 1, "drag cannot select background rows");
        browser.keys.confirm = true;
        frame(&c, &mut browser, 100., 400., 2);
        assert_eq!(browser.confirmation, 1);
        assert_eq!(browser.held, -1, "opening a modal releases drag capture");
    }
}
