use std::rc::Rc;

use imgui::Ui;

use crate::openpal3::loaders::sce_loader::SceFile;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Destination {
    id: i32,
    proc: u32,
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorldMapChoice {
    Cancel,
    Destination(u32),
}

pub(super) struct WorldMapState {
    pub(super) sce: Rc<SceFile>,
    destinations: Vec<Destination>,
    pending: Option<WorldMapChoice>,
}

impl WorldMapState {
    pub(super) fn new(sce: SceFile) -> Self {
        let mut destinations = Vec::new();
        for header in &sce.proc_headers {
            if !(100..=137).contains(&header.id) {
                continue;
            }
            if !sce
                .procs
                .get(&header.id)
                .is_some_and(|proc| !proc.inst.is_empty())
            {
                continue;
            }
            let name = header
                .name
                .strip_prefix("从大地图进入")
                .unwrap_or(&header.name);
            destinations.push(Destination {
                id: (header.id - 100) as i32,
                proc: header.id,
                name: name.to_string(),
            });
        }
        destinations.sort_by_key(|destination| destination.id);
        Self {
            sce: Rc::new(sce),
            destinations,
            pending: None,
        }
    }

    pub(super) fn choose(
        &mut self,
        selection: &str,
        enabled: impl Fn(i32) -> bool,
    ) -> Result<(), String> {
        if selection.eq_ignore_ascii_case("cancel") || selection.eq_ignore_ascii_case("exit") {
            self.pending = Some(WorldMapChoice::Cancel);
            return Ok(());
        }
        let destination = self.destinations.iter().find(|destination| {
            destination.name.eq_ignore_ascii_case(selection)
                || destination.id.to_string() == selection
                || destination.proc.to_string() == selection
        });
        let Some(destination) = destination else {
            return Err(format!("unknown PAL3 world-map destination {selection}"));
        };
        if !enabled(destination.id) {
            return Err(format!(
                "PAL3 world-map destination {selection} is not enabled"
            ));
        }
        self.pending = Some(WorldMapChoice::Destination(destination.proc));
        Ok(())
    }

    pub(super) fn advance(
        &mut self,
        ui: &Ui,
        enabled: impl Fn(i32) -> bool,
    ) -> Option<WorldMapChoice> {
        if let Some(choice) = self.pending.take() {
            return Some(choice);
        }
        let mut choice = None;
        let size = ui.io().display_size;
        ui.window("大地图")
            .position(
                [
                    ((size[0] - 360.).max(0.)) * 0.5,
                    ((size[1] - 420.).max(0.)) * 0.5,
                ],
                imgui::Condition::Always,
            )
            .size([360., 420.], imgui::Condition::Always)
            .build(|| {
                let mut available = false;
                for destination in &self.destinations {
                    if enabled(destination.id) {
                        available = true;
                        if ui.button(format!(
                            "{}##world-map-{}",
                            destination.name, destination.id
                        )) {
                            choice = Some(WorldMapChoice::Destination(destination.proc));
                        }
                    }
                }
                if !available {
                    ui.text("暂无可用地点");
                }
                if ui.button("返回") {
                    choice = Some(WorldMapChoice::Cancel);
                }
            });
        choice
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::loaders::sce_loader::{SceProc, SceProcHeader};
    use std::collections::HashMap;

    fn file() -> SceFile {
        let headers = [
            (100, "从大地图进入唐家堡"),
            (101, "empty"),
            (102, "从大地图进入蜀山"),
        ];
        SceFile {
            proc_num: headers.len() as u16,
            proc_headers: headers
                .iter()
                .map(|(id, name)| SceProcHeader {
                    id: *id,
                    offset: 0,
                    name: (*name).into(),
                })
                .collect(),
            procs: HashMap::from(headers.map(|(id, name)| {
                (
                    id,
                    SceProc {
                        id,
                        name: name.into(),
                        local_vars: vec![],
                        inst: if id == 101 { vec![] } else { vec![1] },
                    },
                )
            })),
        }
    }

    #[test]
    fn world_map_filters_empty_native_procs_and_accepts_id_name_or_cancel() {
        let mut map = WorldMapState::new(file());
        assert_eq!(map.destinations.len(), 2);
        assert!(map.choose("101", |_| true).is_err());
        assert!(map.choose("2", |_| false).is_err());
        assert!(map.choose("蜀山", |id| id == 2).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Destination(102)));
        assert!(map.choose("100", |_| true).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Destination(100)));
        assert!(map.choose("cancel", |_| false).is_ok());
        assert_eq!(map.pending, Some(WorldMapChoice::Cancel));
    }

    #[test]
    #[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
    fn shipped_world_map_scripts_supply_native_destination_procedures() {
        use crate::openpal3::loaders::sce_loader::sce_load_from_file;
        for (variable, count, id, name) in [
            ("PAL3_ASSET_PATH", 38, 131, "唐家堡"),
            ("PAL3A_ASSET_PATH", 11, 100, "唐家堡"),
        ] {
            let vfs = packfs::init_virtual_fs(std::env::var(variable).unwrap(), None);
            let sce = sce_load_from_file(&vfs, "/basedata/basedata/ui/bigmap/bigmap.sce");
            let mut map = WorldMapState::new(sce);
            assert_eq!(map.destinations.len(), count);
            assert!(map.choose(name, |_| true).is_ok());
            assert_eq!(map.pending, Some(WorldMapChoice::Destination(id)));
        }
    }
}
