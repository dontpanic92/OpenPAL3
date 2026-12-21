use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

pub(crate) struct TaskDefinition {
    pub id: u32,
    pub group: u32,
    pub title: String,
    pub description: String,
    pub last: bool,
}

pub(crate) fn read_tasks(text: &str) -> Result<BTreeMap<u32, TaskDefinition>> {
    let (_, body) = text
        .split_once("BEGIN, task")
        .context("Missing PAL3A task section")?;
    let (body, _) = body
        .rsplit_once("END")
        .context("Missing PAL3A task section end")?;
    let mut tasks = BTreeMap::new();
    for record in body.split('#') {
        let value = |key| {
            let mut rest = record;
            for line in record.split_inclusive('\n') {
                if let Some((label, _)) = line.split_once('$')
                    && label.trim() == key
                {
                    let (_, rest) = rest.split_once('$')?;
                    let (text, _) = rest.split_once('&')?;
                    return Some(text.trim().replace("\r\n", "\n"));
                }
                rest = &rest[line.len()..];
            }
            None
        };
        let Some(id) = value("tname") else { continue };
        let id = id.parse().context("Invalid PAL3A task ID")?;
        let group = value("type")
            .context("Missing PAL3A task group")?
            .parse()
            .context("Invalid PAL3A task group")?;
        let title = value("title").context("Missing PAL3A task title")?;
        let description = value("info").context("Missing PAL3A task description")?;
        let last = value("last").as_deref() == Some("1");
        ensure!(
            tasks
                .insert(
                    id,
                    TaskDefinition {
                        id,
                        group,
                        title,
                        description,
                        last
                    }
                )
                .is_none(),
            "Duplicate PAL3A task {id}"
        );
    }
    ensure!(!tasks.is_empty(), "Empty PAL3A task section");
    Ok(tasks)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TaskJournal(Vec<TaskEntry>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TaskEntry {
    pub id: u32,
    pub group: u32,
    pub finished: bool,
}

impl TaskJournal {
    pub(crate) fn append(&mut self, task: &TaskDefinition) {
        if let Some(entry) = self.0.iter_mut().find(|entry| entry.group == task.group) {
            entry.id = task.id;
        } else {
            let entry = TaskEntry {
                id: task.id,
                group: task.group,
                finished: false,
            };
            if task.group == 0 {
                self.0.insert(0, entry);
            } else {
                self.0.push(entry);
            }
        }
    }

    pub(crate) fn finish(&mut self, task: &TaskDefinition) {
        if task.last
            && let Some(entry) = self.0.iter_mut().find(|entry| entry.group == task.group)
        {
            entry.finished = true;
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn display_entry(&self, index: usize) -> Option<&TaskEntry> {
        // The current main task stays first; side groups run in reverse insertion order.
        let len = self.0.len();
        if index >= len {
            return None;
        }
        let main = self.0[0].group == 0;
        let stored_index = if main && index == 0 {
            0
        } else {
            len - index - usize::from(!main)
        };
        self.0.get(stored_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::states::persistent_state::PersistentState};

    #[test]
    fn task_journal_updates_in_place_and_only_finishes_existing_final_groups() {
        let task = |id, group, last| TaskDefinition {
            id,
            group,
            last,
            title: String::new(),
            description: String::new(),
        };
        let mut state = PersistentState::new(GameType::PAL3A.app_name().into());
        let journal = state.task_journal_mut();
        journal.finish(&task(3, 1, true));
        assert!(journal.is_empty());
        journal.append(&task(1, 1, false));
        journal.append(&task(4, 2, false));
        assert_eq!(journal.display_entry(0).unwrap().id, 4);
        journal.append(&task(179, 0, false));
        journal.finish(&task(1, 1, false));
        assert!(!journal.display_entry(2).unwrap().finished);
        journal.finish(&task(3, 1, true));
        journal.append(&task(2, 1, false));
        journal.append(&task(180, 0, false));
        let rows = (0..journal.len())
            .map(|i| {
                let entry = journal.display_entry(i).unwrap();
                (entry.id, entry.finished)
            })
            .collect::<Vec<_>>();
        assert_eq!(rows, [(180, false), (4, false), (2, true)]);
        assert!(journal.display_entry(3).is_none());
        let mut json = serde_json::to_value(&state).unwrap();
        let restored: PersistentState = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(restored.task_journal(), state.task_journal());
        json.as_object_mut().unwrap().remove("task_journal");
        let legacy: PersistentState = serde_json::from_value(json).unwrap();
        assert!(legacy.task_journal().is_empty());
    }

    #[test]
    #[ignore = "requires PAL3A_ASSET_PATH"]
    fn shipped_pal3a_journal_definitions_use_chain_ids_and_trim_trailing_line_breaks() {
        use common::store_ext::StoreExt2;
        let vfs = packfs::init_virtual_fs(std::env::var("PAL3A_ASSET_PATH").unwrap(), None);
        let text = vfs
            .read_to_end_from_gbk("/basedata/basedata/datascript/task.txt")
            .unwrap();
        let tasks = read_tasks(&text).unwrap();
        assert_eq!(tasks.len(), 186);
        assert_eq!(tasks.values().filter(|task| task.group == 0).count(), 124);
        assert_eq!(tasks.values().filter(|task| task.last).count(), 19);
        assert_eq!(tasks[&1].group, 1);
        assert!(!tasks[&1].last);
        assert_eq!(tasks[&3].group, 1);
        assert!(tasks[&3].last);
        assert_eq!(tasks[&5].group, 2);
        assert!(tasks[&5].last);
        assert_eq!(tasks[&179].group, 0);
        assert!(tasks[&21].description.ends_with('。'));
        assert!(!tasks.contains_key(&999));
    }

    #[test]
    fn task_journal_parser_keeps_internal_line_breaks() {
        let tasks = read_tasks(
            "BEGIN, task\r\ntname $005&\r\ntitle $Example&\r\ninfo $First\r\nSecond\r\n&\r\ntype $2&\r\n#\r\nEND",
        )
        .unwrap();
        assert_eq!(tasks[&5].description, "First\nSecond");
    }
}
