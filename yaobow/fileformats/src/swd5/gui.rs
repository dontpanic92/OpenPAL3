use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuiWidgetType {
    Plane,
    Button,
    Label,
    Progress,
    ScrollBar,
    Unknown(String),
}

impl GuiWidgetType {
    fn from_str(s: &str) -> Self {
        match s {
            "Plane" => Self::Plane,
            "Button" => Self::Button,
            "Label" => Self::Label,
            "Progress" => Self::Progress,
            "ScrollBar" => Self::ScrollBar,
            other => Self::Unknown(other.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuiWidget {
    pub name: String,
    pub parent: String,
    pub widget_type: GuiWidgetType,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub order: i32,
    pub visible: bool,
    pub enable: bool,
    pub color: [f32; 4],
    pub border_type: i32,
    pub image_normal: i32,
    pub image_hover: i32,
    pub image_press: i32,
    pub image_disabled: i32,
    pub bar_image: i32,
    pub label_text: String,
    pub font_size: f32,
    pub font_id: Option<u32>,
    pub font_color_normal: [f32; 4],
    pub font_border_color: [f32; 4],
    pub line_spacing: f32,
    pub text_view: [Option<f32>; 4],
}

impl GuiWidget {
    fn new(name: String) -> Self {
        Self {
            name,
            parent: String::new(),
            widget_type: GuiWidgetType::Plane,
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            order: 0,
            visible: true,
            enable: true,
            color: [1.0, 1.0, 1.0, 1.0],
            border_type: 0,
            image_normal: 0,
            image_hover: 0,
            image_press: 0,
            image_disabled: 0,
            bar_image: 0,
            label_text: String::new(),
            font_size: 16.0,
            font_id: None,
            font_color_normal: [1.0, 1.0, 1.0, 1.0],
            font_border_color: [0.0; 4],
            line_spacing: 0.0,
            text_view: [None; 4],
        }
    }
}

/// Declarative UI layout parsed from the SWD5 family's `GUI/*.txt` files.
#[derive(Debug, Clone)]
pub struct GuiLayout {
    pub widgets: Vec<GuiWidget>,
    index_by_name: HashMap<String, usize>,
}

impl GuiLayout {
    pub fn parse(text: &str) -> Self {
        let mut widgets: Vec<GuiWidget> = Vec::new();
        let mut index_by_name: HashMap<String, usize> = HashMap::new();

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
                let name = line[1..line.len() - 1].trim().to_string();
                let idx = widgets.len();
                index_by_name.insert(name.clone(), idx);
                widgets.push(GuiWidget::new(name));
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let Some(cur) = widgets.last_mut() else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "parent" => cur.parent = val.to_string(),
                "type" => cur.widget_type = GuiWidgetType::from_str(val),
                "x" => cur.x = val.parse().unwrap_or(0.0),
                "y" => cur.y = val.parse().unwrap_or(0.0),
                "width" => cur.width = val.parse().unwrap_or(0.0),
                "height" => cur.height = val.parse().unwrap_or(0.0),
                "order" => cur.order = val.parse().unwrap_or(0),
                "visible" => cur.visible = val.eq_ignore_ascii_case("true"),
                "enable" => cur.enable = val.eq_ignore_ascii_case("true"),
                "color" => cur.color = parse_argb_hex(val),
                "borderType" => cur.border_type = val.parse().unwrap_or(0),
                "borderImageNormal" => cur.image_normal = val.parse().unwrap_or(0),
                "borderImageMove" => cur.image_hover = val.parse().unwrap_or(0),
                "borderImagePress" => cur.image_press = val.parse().unwrap_or(0),
                "borderImageNull" => cur.image_disabled = val.parse().unwrap_or(0),
                "barImage" => cur.bar_image = val.parse().unwrap_or(0),
                "labelText" => cur.label_text = val.to_string(),
                "fontSize" => cur.font_size = val.parse().unwrap_or(16.0),
                "fontID" => cur.font_id = val.parse().ok(),
                "fontColorNormal" | "fontNormalColor" => {
                    cur.font_color_normal = parse_argb_hex(val)
                }
                "fontBorderColorNormal" => {
                    cur.font_border_color = if val == "0" {
                        [0.0; 4]
                    } else {
                        parse_argb_hex(val)
                    };
                }
                "colspacing" => cur.line_spacing = val.parse().unwrap_or(0.0),
                "viewLeft" => cur.text_view[0] = val.parse().ok(),
                "viewTop" => cur.text_view[1] = val.parse().ok(),
                "viewRight" => cur.text_view[2] = val.parse().ok(),
                "viewBottom" => cur.text_view[3] = val.parse().ok(),
                _ => {}
            }
        }

        Self {
            widgets,
            index_by_name,
        }
    }

    pub fn get(&self, name: &str) -> Option<&GuiWidget> {
        let &idx = self.index_by_name.get(name)?;
        self.widgets.get(idx)
    }

    /// Resolve a widget's `[x, y, width, height]` in root design space by
    /// walking its `parent` chain up to `GuiRoot`.
    pub fn abs_rect(&self, name: &str) -> Option<[f32; 4]> {
        let w = self.get(name)?;
        let mut x = w.x;
        let mut y = w.y;
        let mut cur_parent = w.parent.as_str();
        let mut depth = 0;
        while !cur_parent.is_empty() && cur_parent != "GuiRoot" && depth < 32 {
            let Some(p) = self.get(cur_parent) else {
                break;
            };
            x += p.x;
            y += p.y;
            cur_parent = p.parent.as_str();
            depth += 1;
        }
        Some([x, y, w.width, w.height])
    }

    pub fn canvas_size(&self, name: &str) -> Option<[f32; 2]> {
        let mut widget = self.get(name)?;
        for _ in 0..32 {
            if widget.parent == "GuiRoot" {
                return (widget.width > 0.0 && widget.height > 0.0)
                    .then_some([widget.width, widget.height]);
            }
            widget = self.get(&widget.parent)?;
        }
        None
    }

    pub fn is_effectively_visible(&self, name: &str) -> bool {
        let mut cur_name = name;
        let mut depth = 0;
        while !cur_name.is_empty() && cur_name != "GuiRoot" && depth < 32 {
            let Some(w) = self.get(cur_name) else {
                break;
            };
            if !w.visible {
                return false;
            }
            cur_name = w.parent.as_str();
            depth += 1;
        }
        true
    }

    /// Direct children of `parent`, sorted by ascending `order`.
    pub fn children_of(&self, parent: &str) -> Vec<&GuiWidget> {
        let mut out: Vec<(usize, &GuiWidget)> = self
            .widgets
            .iter()
            .enumerate()
            .filter(|(_, w)| w.parent == parent)
            .collect();
        out.sort_by_key(|(idx, w)| (w.order, *idx));
        out.into_iter().map(|(_, w)| w).collect()
    }
}

fn parse_argb_hex(s: &str) -> [f32; 4] {
    let trimmed = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    let Ok(v) = u32::from_str_radix(trimmed, 16) else {
        return [1.0, 1.0, 1.0, 1.0];
    };
    let a = ((v >> 24) & 0xff) as f32 / 255.0;
    let r = ((v >> 16) & 0xff) as f32 / 255.0;
    let g = ((v >> 8) & 0xff) as f32 / 255.0;
    let b = (v & 0xff) as f32 / 255.0;
    // 6-digit RRGGBB values without an alpha byte default to opaque.
    let alpha = if trimmed.len() <= 6 { 1.0 } else { a };
    [r, g, b, alpha]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hierarchy_rects_and_colors() {
        let src = r#"
[plnRoot]
parent = GuiRoot
type = Plane
x = 0
y = 0
width = 1024
height = 768
visible = true
color = f0ffffff
borderImageNormal = 8005

[plnChild]
parent = plnRoot
type = Plane
x = 100
y = 50
width = 200
height = 100
visible = true
order = 2

[btnOk]
parent = plnChild
type = Button
x = 15
y = 25
width = 80
height = 30
visible = true
borderImageNormal = 9715
borderImageMove = 9716
borderImagePress = 9717
"#;
        let layout = GuiLayout::parse(src);
        assert_eq!(layout.abs_rect("btnOk"), Some([115.0, 75.0, 80.0, 30.0]));
        assert!(layout.is_effectively_visible("btnOk"));
        let btn = layout.get("btnOk").unwrap();
        assert_eq!(btn.widget_type, GuiWidgetType::Button);
        assert_eq!(btn.image_normal, 9715);
        assert_eq!(btn.image_hover, 9716);
        assert_eq!(btn.image_press, 9717);

        let root = layout.get("plnRoot").unwrap();
        assert!((root.color[3] - (0xf0 as f32 / 255.0)).abs() < 1e-4);
    }

    #[test]
    fn reads_text_styles_and_canvas_from_both_gui_schemas() {
        let layout = GuiLayout::parse(
            "[root]\nparent=GuiRoot\nwidth=800\nheight=600\n\
             [panel]\nparent=root\nx=10\ny=20\n\
             [memo]\nparent=panel\ntype=Memo\nx=4\ny=8\nwidth=200\nheight=100\n\
             fontSize=20\nfontNormalColor=ffe8ebeb\nviewLeft=2\nviewBottom=98\ncolspacing=5\n\
             [label]\nparent=root\ntype=Label\nfontID=4\nfontBorderColorNormal=ff000000\n",
        );
        assert_eq!(layout.canvas_size("memo"), Some([800.0, 600.0]));
        assert_eq!(layout.abs_rect("memo"), Some([14.0, 28.0, 200.0, 100.0]));
        let memo = layout.get("memo").unwrap();
        assert_eq!(memo.font_size, 20.0);
        assert_eq!(
            memo.font_color_normal,
            [232.0 / 255.0, 235.0 / 255.0, 235.0 / 255.0, 1.0]
        );
        assert_eq!(memo.text_view, [Some(2.0), None, None, Some(98.0)]);
        assert_eq!(memo.line_spacing, 5.0);
        let label = layout.get("label").unwrap();
        assert_eq!(label.font_id, Some(4));
        assert_eq!(label.font_border_color, [0.0, 0.0, 0.0, 1.0]);
    }
}
