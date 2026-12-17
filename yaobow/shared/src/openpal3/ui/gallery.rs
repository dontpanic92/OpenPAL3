use crosscom::ComRc;
use radiance::comdef::IUiHost;
use radiance_scripting::comdef::services::IVideoHandle;

use super::canvas::{Canvas, Pointer, variant};
use crate::openpal3::comdef::{IPal3MinigameGallery, IPal3MovieGallery, IPal3UiAtlas};

#[derive(Clone)]
pub(super) enum Snapshot {
    Movies(ComRc<IPal3MovieGallery>),
    Minigames(ComRc<IPal3MinigameGallery>),
}

pub(super) struct Gallery {
    snapshot: Option<Snapshot>,
    pub movie: Option<ComRc<IVideoHandle>>,
    pub selected: i32,
    pub feedback: String,
    held: i32,
    prev_down: bool,
    blocked: bool,
}

impl Default for Gallery {
    fn default() -> Self {
        Self {
            snapshot: None,
            movie: None,
            selected: -1,
            feedback: String::new(),
            held: -1,
            prev_down: true,
            blocked: false,
        }
    }
}

impl Gallery {
    pub fn begin(&mut self, snapshot: Snapshot) {
        self.snapshot = Some(snapshot);
        self.selected = -1;
        self.feedback.clear();
        self.held = -1;
        self.prev_down = true;
        self.blocked = false;
    }

    pub fn paint(&mut self, ui: &ComRc<IUiHost>, atlas: &ComRc<IPal3UiAtlas>, escape: bool) -> i32 {
        ui.set_press_latch(-1);
        let down = ui.mouse_down(0);
        let press = down && !self.prev_down;
        let release = !down && self.prev_down;
        self.prev_down = down;
        ui.fill_rect(
            0.,
            0.,
            ui.display_size_x() as f32,
            ui.display_size_y() as f32,
            0.,
            0.,
            0.,
            1.,
        );
        let Some(c) = Canvas::fitted(ui, Some(atlas)) else {
            return -2;
        };
        if let Some(movie) = self.movie.clone() {
            if escape || movie.state() == 0 {
                movie.stop();
                self.movie = None;
                self.held = -1;
                self.blocked = true;
                return -2;
            }
            let w = f64::from(movie.width());
            let h = f64::from(movie.height());
            let x = (800. - w) * 0.5;
            let y = (600. - h) * 0.5;
            c.clip([0., 0., 800., 600.], |c| {
                c.image(
                    movie.texture_com_id(),
                    [x, y, x + w, y + h],
                    [0., 0., 1., 1.],
                )
            });
            return -2;
        }
        if self.blocked && !down {
            self.blocked = false;
        }
        if escape {
            return -1;
        }
        let Some(snapshot) = self.snapshot.clone() else {
            return -2;
        };
        let p = Pointer {
            x: (f64::from(ui.mouse_pos_x()) - c.x) / c.scale,
            y: (f64::from(ui.mouse_pos_y()) - c.y) / c.scale,
            press,
            release,
            down,
        };
        let movies = matches!(snapshot, Snapshot::Movies(_));
        let count = if movies { 52 } else { 3 };
        let mut action = -2;
        c.clip([0., 0., 800., 600.], |c| {
            let root = if movies {
                "ui/menu/qcym/"
            } else {
                "ui/menu/bbty/"
            };
            c.blit(&format!("{root}background.tga"), 0., 0., 800., 600.);
            let mut hover = -1;
            for i in 0..count {
                let unlocked = match &snapshot {
                    Snapshot::Movies(s) => s.unlocked(i),
                    Snapshot::Minigames(s) => s.unlocked(i),
                };
                if movies && !unlocked {
                    continue;
                }
                let (x, y, w, h) = if movies {
                    (
                        44. + f64::from(i % 8) * 89.,
                        60. + f64::from(i / 8) * 68.,
                        86.,
                        63.,
                    )
                } else {
                    (18. + f64::from(i) * 257., 190., 256., 344.)
                };
                let name = if movies {
                    format!(
                        "{root}qcym_{}{}.tga",
                        "ABCDEFJ".as_bytes()[(i / 8) as usize] as char,
                        i % 8
                    )
                } else {
                    format!(
                        "{root}{}.tga",
                        if !unlocked {
                            "no"
                        } else {
                            ["mountain", "xyx_jd", "xyx_hx"][i as usize]
                        }
                    )
                };
                c.blit(&name, x, y, w, h);
                let over = p.over(x, y, w, h);
                if over {
                    hover = i;
                }
                if unlocked && !self.blocked {
                    if press && over {
                        self.held = i;
                    }
                    if release && over && self.held == i {
                        self.selected = i;
                        self.feedback.clear();
                        action = i;
                    }
                }
            }
            if let Snapshot::Minigames(s) = &snapshot {
                if hover >= 0 && s.unlocked(hover) {
                    c.blit(
                        &format!("{root}{}.tga", ["sdcty", "jd", "hx"][hover as usize]),
                        136.,
                        58.,
                        512.,
                        100.,
                    );
                }
            }
            let back = p.over(745., 537., 56., 62.);
            if !self.blocked {
                if press && back {
                    self.held = count;
                }
                if release && back && self.held == count {
                    action = -1;
                }
            }
            c.blit(
                &format!("ui/menu/sub_exit{}.tga", variant(back, down)),
                745.,
                537.,
                56.,
                64.,
            );
            if !down {
                self.held = -1;
            }
            let desc = if !self.feedback.is_empty() {
                self.feedback.clone()
            } else {
                match &snapshot {
                    Snapshot::Movies(s) if hover >= 0 => s.title(hover).to_string(),
                    Snapshot::Minigames(s) if hover >= 0 && s.unlocked(hover) => {
                        s.description(hover).to_string()
                    }
                    _ => String::new(),
                }
            };
            let (x, y, x1, y1, width, line_height) = if movies {
                (408., 476., 744., 526., 42, 16.)
            } else {
                (192., 66., 620., 148., 48, 18.)
            };
            c.clip([x, y, x1, y1], |c| {
                let mut line = String::new();
                let mut units = 0;
                let mut row = 0.;
                for ch in desc.chars() {
                    let advance = if ch.is_ascii() { 1 } else { 2 };
                    if ch == '\n' || units + advance > width {
                        c.text(x, y + row, 16., [0., 0., 0., 1.], &line);
                        line.clear();
                        units = 0;
                        row += line_height;
                    }
                    if ch != '\n' {
                        line.push(ch);
                        units += advance;
                    }
                }
                c.text(x, y + row, 16., [0., 0., 0., 1.], &line);
            });
        });
        action
    }
}
