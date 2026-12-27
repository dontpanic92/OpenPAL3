use std::rc::Rc;

use anyhow::{Context, Result, ensure};
use crosscom::ComRc;
use radiance::{
    comdef::IUiHost,
    ui::{UiEvent, UiPointer, UiTree},
};
use radiance_scripting::comdef::services::IUiLayoutHandle;

use crate::openpal4::{
    gameplay::{GameplayCatalog, QuizQuestion},
    session::Pal4Session,
};

use super::{IPal4Service, Pal4Service, build_title_tree, fit, play_button_click};

const QUIZ_LAYOUT: &str = "/gamedata/ui/layouts/PalTestWindow.xml";
const RESULT_LAYOUT: &str = "/gamedata/ui/layouts/CommonDialog.xml";
const CATEGORIES: [&str; 3] = ["BtnHistory", "BtnStory", "BtnWorld"];
const ANSWERS: [&str; 3] = ["StaticAnswer1", "StaticAnswer2", "StaticAnswer3"];
const PASSED_MESSAGE: i32 = 215;
const FAILED_MESSAGE: i32 = 216;

struct QuizRun {
    category: usize,
    question: usize,
    selected: usize,
    passed: bool,
}

impl QuizRun {
    fn new(category: usize) -> Self {
        Self {
            category,
            question: 0,
            selected: 0,
            passed: true,
        }
    }

    fn confirm(&mut self, questions: &[QuizQuestion]) -> Option<bool> {
        self.passed &= self.selected == questions[self.question].correct;
        self.question += 1;
        self.selected = 0;
        (self.question == questions.len()).then_some(self.passed)
    }
}

#[derive(Default)]
enum Screen {
    #[default]
    Closed,
    Categories,
    Question(QuizRun),
    Result,
}

pub(super) struct TitleQuiz {
    catalog: Rc<GameplayCatalog>,
    layout: ComRc<IUiLayoutHandle>,
    tree: UiTree,
    result_layout: ComRc<IUiLayoutHandle>,
    result_tree: UiTree,
    screen: Screen,
}

impl TitleQuiz {
    pub(super) fn load(service: &ComRc<IPal4Service>) -> Result<Self> {
        let catalog = service.inner::<Pal4Service>().title_gameplay_catalog()?;
        ensure!(
            catalog
                .quiz_questions
                .iter()
                .any(|questions| !questions.is_empty()),
            "no PAL4 title quiz questions"
        );
        let layout = service.open_layout(QUIZ_LAYOUT).context(QUIZ_LAYOUT)?;
        let result_layout = service.open_layout(RESULT_LAYOUT).context(RESULT_LAYOUT)?;
        let (tree, result_tree) = build_quiz_trees(&layout, &result_layout)?;
        for id in [PASSED_MESSAGE, FAILED_MESSAGE] {
            ensure!(
                catalog.game_strings.contains_key(&id),
                "missing quiz GameString {id}"
            );
        }
        Ok(Self {
            catalog,
            tree,
            layout,
            result_layout,
            result_tree,
            screen: Screen::Closed,
        })
    }

    pub(super) fn is_open(&self) -> bool {
        !matches!(self.screen, Screen::Closed)
    }

    pub(super) fn open(&mut self) {
        self.screen = Screen::Categories;
        self.sync_controls();
    }

    fn sync_controls(&mut self) {
        let run = match &self.screen {
            Screen::Question(run) => Some(run),
            _ => None,
        };
        let question = run.map(|run| &self.catalog.quiz_questions[run.category][run.question]);
        for (category, name) in CATEGORIES.iter().enumerate() {
            if let Some(node) = self.tree.find_mut(name) {
                node.enabled = run.is_none_or(|run| run.category != category)
                    && !self.catalog.quiz_questions[category].is_empty();
            }
        }
        for name in ["PanelQuestion", "EditQuestion", "BtnOk"] {
            if let Some(node) = self.tree.find_mut(name) {
                node.visible = question.is_some();
            }
        }
        if let Some(node) = self.tree.find_mut("EditQuestion") {
            node.caption = question.map(|row| row.text.clone());
        }
        for (answer, name) in ANSWERS.iter().enumerate() {
            if let Some(node) = self.tree.find_mut(name) {
                node.visible = question.is_some();
                node.set_selected(run.is_some_and(|run| run.selected == answer));
                node.caption = question.map(|row| row.answers[answer].clone());
                node.caption_style.vertical_center = true;
            }
        }
    }

    fn click(&mut self, name: &str, service: &ComRc<IPal4Service>) {
        if name == "BtnClose" {
            self.screen = Screen::Closed;
        } else if let Some(category) = CATEGORIES.iter().position(|category| *category == name) {
            if !self.catalog.quiz_questions[category].is_empty() {
                self.screen = Screen::Question(QuizRun::new(category));
            }
        } else if let Screen::Question(run) = &mut self.screen {
            if let Some(answer) = ANSWERS.iter().position(|answer| *answer == name) {
                run.selected = answer;
            } else if name == "BtnOk" {
                let category = run.category;
                if let Some(passed) = run.confirm(&self.catalog.quiz_questions[category]) {
                    self.finish(category, passed, service);
                }
            }
        }
        self.sync_controls();
    }

    fn finish(&mut self, category: usize, passed: bool, service: &ComRc<IPal4Service>) {
        let native = service.inner::<Pal4Service>();
        if passed {
            if let Err(error) = Pal4Session::record_title_quiz_pass(category) {
                log::error!("PAL4 title quiz category {category}: {error:#}");
                self.screen = Screen::Categories;
                return;
            }
            native.play_title_cue("WA23");
        }
        let id = if passed {
            PASSED_MESSAGE
        } else {
            FAILED_MESSAGE
        };
        if let Some(node) = self.result_tree.find_mut("Message") {
            node.caption = Some(self.catalog.game_strings[&id].clone());
            node.caption_style.centered = true;
        }
        native.play_title_cue("WA04");
        self.screen = Screen::Result;
    }

    pub(super) fn paint(&mut self, ui: &ComRc<IUiHost>, service: &ComRc<IPal4Service>) {
        let (fitted, scale) = fit(ui, &self.layout);
        if scale <= 0. {
            return;
        }
        let pointer = UiPointer::sample_host(ui);
        let modal = matches!(self.screen, Screen::Result);
        let events = self.tree.render(
            ui,
            [fitted.x, fitted.y],
            scale,
            if modal {
                UiPointer::disabled()
            } else {
                pointer
            },
        );
        if modal {
            let frame = self.result_tree.find("FrameButton").unwrap().rect;
            let events = self.result_tree.render(
                ui,
                [
                    fitted.x + (fitted.w - frame.width * scale) * 0.5,
                    fitted.y + (fitted.h - (frame.y + frame.height) * scale) * 0.5,
                ],
                scale,
                pointer,
            );
            if let Some(id) = events.into_iter().find_map(|event| match event {
                UiEvent::Clicked { id, name } if name == "BtOk" => Some(id),
                _ => None,
            }) {
                self.screen = Screen::Categories;
                play_button_click(&self.result_layout, id, service);
            }
        } else if let Some((id, name)) = events.into_iter().find_map(|event| match event {
            UiEvent::Clicked { id, name } => Some((id, name)),
            _ => None,
        }) {
            self.click(&name, service);
            play_button_click(&self.layout, id, service);
        }
    }
}

fn build_quiz_trees(
    layout: &ComRc<IUiLayoutHandle>,
    result_layout: &ComRc<IUiLayoutHandle>,
) -> Result<(UiTree, UiTree)> {
    let tree = build_title_tree(layout, "EditQuestion");
    for name in CATEGORIES.into_iter().chain(ANSWERS).chain([
        "PanelQuestion",
        "EditQuestion",
        "BtnOk",
        "BtnClose",
    ]) {
        ensure!(tree.find(name).is_some(), "missing PAL4 quiz widget {name}");
    }
    let mut result = build_title_tree(result_layout, "Message");
    for name in ["FrameButton", "Message", "BtOk"] {
        ensure!(
            result.find(name).is_some(),
            "missing PAL4 quiz result widget {name}"
        );
    }
    for name in ["BtYes", "BtNo"] {
        if let Some(node) = result.find_mut(name) {
            node.visible = false;
        }
    }
    Ok((tree, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(correct: usize) -> QuizQuestion {
        QuizQuestion {
            text: String::new(),
            answers: Default::default(),
            correct,
        }
    }

    #[test]
    fn title_quiz_completes_on_last_confirmation_and_resets_answer() {
        let questions = [question(1), question(0)];
        let mut quiz = QuizRun::new(2);
        quiz.selected = 1;
        assert_eq!(quiz.confirm(&questions), None);
        assert_eq!(quiz.selected, 0);
        assert_eq!(quiz.confirm(&questions), Some(true));
    }

    #[test]
    fn title_quiz_wrong_answer_cannot_be_repaired_by_later_answers() {
        let questions = [question(2), question(0)];
        let mut quiz = QuizRun::new(0);
        assert_eq!(quiz.confirm(&questions), None);
        assert_eq!(quiz.confirm(&questions), Some(false));

        let mut retry = QuizRun::new(0);
        retry.selected = 2;
        assert_eq!(retry.confirm(&questions), None);
        assert_eq!(retry.confirm(&questions), Some(true));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn title_quiz_uses_shipped_questions_and_controls() {
        use std::{cell::RefCell, path::PathBuf};

        use common::store_ext::StoreExt2;
        use fileformats::pal4::database::{Database, Value};
        use radiance_scripting::services::ImguiTextureCache;

        use crate::{
            loaders::cegui::ui_layout_handle::UiLayoutHandle,
            openpal4::object_blend::tests::eft_fixture_loader,
        };

        let data = PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap()).join("gamedata");
        let vfs =
            ["ui", "database"]
                .into_iter()
                .fold(mini_fs::MiniFs::new(false), |vfs, archive| {
                    vfs.mount(
                        &format!("/gamedata/{archive}"),
                        packfs::cpk::CpkFs::new(data.join(format!("{archive}.cpk"))).unwrap(),
                    )
                });
        let loader = eft_fixture_loader(vfs);
        let catalog = loader.gameplay_catalog().unwrap();
        let bytes = loader
            .vfs()
            .read_to_end("/gamedata/database/Pal4db.db")
            .unwrap();
        let database = Database::read(&bytes).unwrap();
        let table = database
            .tables
            .iter()
            .find(|t| t.name == "GameQuestion")
            .unwrap();
        for (category, questions) in catalog.quiz_questions.iter().enumerate() {
            let authored: Vec<_> = table
                .rows
                .iter()
                .filter(|row| matches!(&row[..], [.., Value::Integer(window)] if *window == category as i32 + 1))
                .collect();
            assert_eq!(questions.len(), 10);
            assert_eq!(questions.len(), authored.len());
            let mut run = QuizRun::new(category);
            for (index, (question, row)) in questions.iter().zip(authored).enumerate() {
                let [
                    _,
                    Value::Text(text),
                    Value::Text(a1),
                    Value::Text(a2),
                    Value::Text(a3),
                    Value::Integer(key),
                    _,
                ] = &row[..]
                else {
                    panic!("unexpected quiz schema")
                };
                assert!(question.text == *text);
                assert!(
                    [
                        &question.answers[0],
                        &question.answers[1],
                        &question.answers[2]
                    ] == [a1, a2, a3]
                );
                run.selected = (*key - 1) as usize;
                assert_eq!(
                    run.confirm(questions),
                    (index == questions.len() - 1).then_some(true)
                );
            }
        }
        let cache = Rc::new(RefCell::new(ImguiTextureCache::new(
            loader.component_factory(),
        )));
        let title =
            UiLayoutHandle::try_create(loader.vfs(), super::super::MAIN_LAYOUT, cache.clone())
                .unwrap();
        assert!(
            crate::loaders::cegui::ui_tree::build_ui_tree(&title)
                .find("BtnQuest")
                .is_some()
        );
        let layout = UiLayoutHandle::try_create(loader.vfs(), QUIZ_LAYOUT, cache.clone()).unwrap();
        let result = UiLayoutHandle::try_create(loader.vfs(), RESULT_LAYOUT, cache).unwrap();
        let (tree, result) = build_quiz_trees(&layout, &result).unwrap();
        assert!(tree.find("EditQuestion").unwrap().rect.width > 0.0);
        assert!(!result.find("BtYes").unwrap().visible);
        assert!(!result.find("BtNo").unwrap().visible);
    }
}
