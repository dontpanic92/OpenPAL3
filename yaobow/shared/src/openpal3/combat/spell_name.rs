#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SpellNameStep {
    pub show: bool,
    pub hide: bool,
    pub finished: bool,
}

#[derive(Default)]
pub(super) struct SpellName {
    initialized: bool,
    finished: bool,
}

impl SpellName {
    pub fn advance(
        &mut self,
        now: f32,
        start: f32,
        duration: f32,
        cancelled: bool,
        skipped: bool,
    ) -> SpellNameStep {
        let mut step = SpellNameStep::default();
        if !self.finished {
            if !self.initialized {
                self.initialized = true;
                self.finished = skipped;
                step.show = !skipped;
            }
            if !self.finished
                && (cancelled || skipped || f64::from(now) - f64::from(start) > f64::from(duration))
            {
                step.hide = true;
                self.finished = true;
            }
        }
        step.finished = self.finished;
        step
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BannerCaption {
    Spell(u32),
    Text(String),
}

#[derive(Default)]
pub(super) struct SpellNameBanners {
    owners: [usize; 2],
    spells: [Option<u32>; 2],
    captions: [Option<BannerCaption>; 2],
}

impl SpellNameBanners {
    pub fn apply(&mut self, source: usize, spell: u32, step: SpellNameStep) {
        // Native 442d50 counts users; retiring the last writer never restores an older caption.
        let side = usize::from(source >= 5);
        if step.show {
            self.owners[side] += 1;
            if spell != 0 {
                self.spells[side] = Some(spell);
                self.captions[side] = Some(BannerCaption::Spell(spell));
            }
        }
        if step.hide {
            self.owners[side] = self.owners[side].saturating_sub(1);
        }
    }

    pub fn apply_text(&mut self, source: usize, text: &str, step: SpellNameStep) {
        let side = usize::from(source >= 5);
        if step.show {
            self.owners[side] += 1;
            if !text.is_empty() {
                self.captions[side] = Some(BannerCaption::Text(text.to_string()));
            }
        }
        if step.hide {
            self.owners[side] = self.owners[side].saturating_sub(1);
        }
    }

    #[cfg(test)]
    pub fn visible(&self) -> [Option<u32>; 2] {
        std::array::from_fn(|side| {
            // ID0 skips caption assignment, not the native widget's visibility claim.
            (self.owners[side] > 0).then_some(self.spells[side].unwrap_or(0))
        })
    }

    pub fn visible_captions(&self) -> [Option<BannerCaption>; 2] {
        std::array::from_fn(|side| {
            (self.owners[side] > 0).then(|| {
                self.captions[side]
                    .clone()
                    .unwrap_or(BannerCaption::Spell(self.spells[side].unwrap_or(0)))
            })
        })
    }
}

/// Native PAL3 (`[300, 30, 461, 87]`) vs PAL3A (`0x50cc4e..0x50cc7b`: `(800 - 161) / 2 = 319` -> `[319, 30, 480, 87]`).
pub(super) fn banner_rect_for_game(game: crate::GameType) -> [i32; 4] {
    let left = if game == crate::GameType::PAL3A {
        319
    } else {
        300
    };
    [left, 30, left + 161, 87]
}

// Native 541210 centered, single-line GDB names; shipped spell names fit the 145px text area.
#[cfg(test)]
pub(super) fn glyphs(text: &str) -> impl Iterator<Item = (char, [i32; 2])> + '_ {
    glyphs_for_game(crate::GameType::PAL3, text)
}

pub(super) fn glyphs_for_game(
    game: crate::GameType,
    text: &str,
) -> impl Iterator<Item = (char, [i32; 2])> + '_ {
    let bytes: i32 = text
        .chars()
        .map(|glyph| if glyph.is_ascii() { 1 } else { 2 })
        .sum();
    let left = banner_rect_for_game(game)[0] + 8;
    let mut x = left + (145 - bytes * 10) / 2;
    text.chars().map(move |glyph| {
        let position = [x, 48];
        x += if glyph.is_ascii() { 10 } else { 20 };
        (glyph, position)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_names_show_the_widget_and_preserve_previously_retired_captions() {
        for source in [0, 5] {
            let mut banners = SpellNameBanners::default();
            let show = SpellNameStep {
                show: true,
                ..Default::default()
            };
            let hide = SpellNameStep {
                hide: true,
                finished: true,
                ..Default::default()
            };
            let side = usize::from(source >= 5);
            banners.apply(source, 0, show);
            assert_eq!(banners.visible()[side], Some(0));
            assert_eq!(banners.visible()[1 - side], None);
            banners.apply(source, 0, hide);
            assert_eq!(banners.visible(), [None; 2]);
            banners.apply(source, 301, show);
            banners.apply(source, 301, hide);
            banners.apply(source, 0, show);
            assert_eq!(banners.visible()[side], Some(301));
        }
    }

    #[test]
    fn first_cancelled_name_still_replaces_a_retained_shared_caption() {
        let mut banners = SpellNameBanners::default();
        let mut first = SpellName::default();
        banners.apply(0, 301, first.advance(0., 0., 1., false, false));
        let mut second = SpellName::default();
        let step = second.advance(0.5, 0.5, 1., true, false);
        assert!(step.show && step.hide && step.finished);
        banners.apply(4, 302, step);
        assert_eq!(banners.visible(), [Some(302), None]);
        assert!(!first.advance(1., 0., 1., false, false).finished);
        banners.apply(0, 301, first.advance(1.00001, 0., 1., false, false));
        assert_eq!(banners.visible(), [None; 2]);
        assert!(!second.advance(2., 0.5, 1., true, false).hide);
    }

    #[test]
    fn skipped_first_callback_does_not_claim_or_replace_a_banner() {
        let mut banners = SpellNameBanners::default();
        let mut first = SpellName::default();
        banners.apply(5, 301, first.advance(0., 0., 1., false, false));
        let mut skipped = SpellName::default();
        let step = skipped.advance(0., 0., 1., false, true);
        assert_eq!(
            step,
            SpellNameStep {
                finished: true,
                ..Default::default()
            }
        );
        banners.apply(10, 302, step);
        assert_eq!(banners.visible(), [None, Some(301)]);
        banners.apply(5, 301, first.advance(0.5, 0., 1., false, true));
        assert_eq!(banners.visible(), [None; 2]);
    }

    #[test]
    #[ignore = "requires PAL3_SPELL_NAME_ORACLE"]
    fn original_spell_name_callbacks_preserve_shared_caption_ownership() {
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(std::env::var("PAL3_SPELL_NAME_ORACLE").unwrap()).unwrap(),
        )
        .unwrap();
        for case in native["cases"].as_array().unwrap() {
            let mut banners = SpellNameBanners::default();
            let mut callbacks = Vec::new();
            for frame in case["frames"].as_array().unwrap() {
                let now = frame["now"].as_f64().unwrap() as f32;
                for start in frame["starts"].as_array().unwrap() {
                    callbacks.push((SpellName::default(), now, start));
                }
                for (callback, start, packet) in &mut callbacks {
                    let step = callback.advance(
                        now,
                        *start,
                        packet["duration"].as_f64().unwrap() as f32,
                        packet["cancelled"].as_bool().unwrap(),
                        frame["fast"].as_bool().unwrap(),
                    );
                    banners.apply(
                        packet["source"].as_u64().unwrap() as usize,
                        packet["spell"].as_u64().unwrap() as u32,
                        step,
                    );
                }
                for side in 0..2 {
                    assert_eq!(
                        banners.owners[side],
                        frame["widgets"][side]["count"].as_u64().unwrap() as usize,
                        "{case} at {now}"
                    );
                    assert_eq!(
                        banners.visible()[side].is_some(),
                        frame["widgets"][side]["visible"].as_bool().unwrap()
                    );
                    let expected = frame["widgets"][side]["caption"].as_str().unwrap();
                    assert_eq!(
                        banners.spells[side]
                            .map(|id| native["spells"][id.to_string()].as_str().unwrap())
                            .unwrap_or(""),
                        expected,
                        "{case} at {now}"
                    );
                }
            }
        }
        for widget in native["geometry"].as_array().unwrap() {
            let actual: Vec<_> = glyphs(widget["text"]["caption"].as_str().unwrap()).collect();
            for ((glyph, position), expected) in
                actual.iter().zip(widget["glyphs"].as_array().unwrap())
            {
                assert_eq!(glyph.to_string(), expected["text"].as_str().unwrap());
                assert_eq!(serde_json::json!(position), expected["position"]);
            }
            assert_eq!(actual.len(), widget["glyphs"].as_array().unwrap().len());
        }
    }
}
