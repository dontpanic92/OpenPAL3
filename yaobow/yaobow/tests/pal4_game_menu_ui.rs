#![cfg(feature = "pal4")]

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

use crosscom::ComRc;
use p7::interpreter::context::Data;
use radiance_scripting::{
    ScriptHost,
    comdef::services::{IInputService, IInputServiceImpl},
    services::ui_host_recording::{RecordingUiHost, UiCall},
};
use shared::openpal4::{
    gameplay::{
        CharacterStats, EquipmentDefinition, EquipmentType, GameplayCatalog, LevelDefinition,
        PropertyDefinition, RoleDefinition, SkillDefinition,
    },
    menu_state::Pal4MenuState,
    session::Pal4Session,
};
#[path = "fixtures/mod.rs"]
mod fixtures;
use fixtures::assets as install_script_assets;

mod comdef {
    pub use radiance_scripting::comdef::services;
}

struct TestInput {
    key: Rc<Cell<i32>>,
    repeated: Rc<Cell<i32>>,
}
radiance_scripting::ComObject_InputService!(crate::TestInput);
impl IInputServiceImpl for TestInput {
    fn key_down(&self, key: i32) -> bool {
        self.key.get() == key
    }
    fn key_pressed(&self, key: i32) -> bool {
        self.key.get() == key
    }
    fn key_pressed_or_repeated(&self, key: i32) -> bool {
        self.key.get() == key || self.repeated.get() == key
    }
    fn mouse_x(&self) -> f32 {
        0.0
    }
    fn mouse_y(&self) -> f32 {
        0.0
    }
    fn axis(&self, _: i32) -> f32 {
        0.0
    }
    fn mouse_button_down(&self, _: i32) -> bool {
        false
    }
    fn mouse_button_pressed(&self, _: i32) -> bool {
        false
    }
    fn mouse_delta_x(&self) -> f32 {
        0.0
    }
    fn mouse_delta_y(&self) -> f32 {
        0.0
    }
    fn mouse_wheel(&self) -> f32 {
        0.0
    }
}

fn catalog() -> Rc<GameplayCatalog> {
    let mut catalog = GameplayCatalog::default();
    let stats = CharacterStats {
        integers: BTreeMap::from([
            ("CA_MAX_HP".into(), 210),
            ("CA_MAX_MP".into(), 30),
            ("CA_PHYSICAL".into(), 24),
        ]),
        ..Default::default()
    };
    for role in 0..4 {
        catalog.roles.insert(
            role,
            RoleDefinition {
                id: role as i32 + 1001,
                name: format!("Role {role}"),
                model: String::new(),
                physical_atk_range: 0,
                physical_atk_target: 0,
                stats: stats.clone(),
            },
        );
        catalog.levels.insert(
            (role, 1),
            LevelDefinition {
                experience: 54,
                stats: stats.clone(),
            },
        );
    }
    for (id, skill, category) in [
        (3000, 7200, 0),
        (3001, 7201, 0),
        (3003, 7200, 0),
        (3013, 7213, 0),
        (3100, 0, 3),
        (3182, 7294, 2),
    ] {
        catalog.properties.insert(
            id,
            PropertyDefinition {
                id,
                name: format!("Item {id}"),
                description: "A recovery description longer than twenty four characters".into(),
                detail: String::new(),
                category,
                ai_cmd_type: if id == 3182 { 6 } else { 0 },
                target: if id == 3182 {
                    0
                } else {
                    if id == 3003 { 3 } else { 1 }
                },
                model: String::new(),
                texture: String::new(),
                usable_by: [true; 4],
                usable_in_menu: true,
                droppable: true,
                price: 30,
                skill_id: skill,
            },
        );
    }
    for id in 3120..3133 {
        let mut item = catalog.properties[&3100].clone();
        item.id = id;
        item.name = format!("Material {id}");
        catalog.properties.insert(id, item);
    }
    for (id, category, droppable) in [(3067, 2, true), (3300, 3, false), (3301, 4, true)] {
        let mut item = catalog.properties[&3100].clone();
        item.id = id;
        item.category = category;
        item.droppable = droppable;
        catalog.properties.insert(id, item);
    }
    catalog.skills.insert(
        7213,
        SkillDefinition {
            kind: 2,
            trigger: 2,
            duration: 0,
            function: 9118,
            parameters: [1., 0., 0., 2., 0.45, 4., 6., 0.15, 4.],
            attached: 0,
            mutex: 0,
            status: 0,
        },
    );
    catalog.skills.insert(
        7294,
        SkillDefinition {
            kind: 2,
            trigger: 2,
            duration: 0,
            function: 9120,
            parameters: [0.; 9],
            attached: 0,
            mutex: 0,
            status: 0,
        },
    );
    for (id, function) in [(7200, 9118), (7201, 9999)] {
        catalog.skills.insert(
            id,
            SkillDefinition {
                kind: 3,
                trigger: 2,
                duration: 0,
                function,
                parameters: [1.0, 0.0, 0.0, 2.0, 300.0, 0.0, 0.0, 0.0, 0.0],
                attached: 0,
                mutex: 0,
                status: 0,
            },
        );
    }
    for id in [3501, 3502] {
        catalog.equipment.insert(
            id,
            EquipmentDefinition {
                id,
                kind: EquipmentType::Sword,
                name: format!("Sword {id}"),
                description: "Sword".into(),
                model: String::new(),
                texture: String::new(),
                level_limits: [1, 0, 0, 1],
                price: 300,
                skill_id: 0,
                forge_potential: 3,
                ling_info: String::new(),
                stats: CharacterStats {
                    integers: [("CA_PHYSICAL".into(), 10)].into(),
                    ..Default::default()
                },
            },
        );
    }
    for (id, kind, name) in [
        (3558, EquipmentType::Head, "Head"),
        (3586, EquipmentType::Body, "Body"),
        (3612, EquipmentType::Feet, "Feet"),
    ] {
        let mut item = catalog.equipment[&3502].clone();
        item.id = id;
        item.kind = kind;
        item.name = name.into();
        item.stats = CharacterStats::default();
        catalog.equipment.insert(id, item);
    }
    Rc::new(catalog)
}

struct Harness {
    host: Rc<ScriptHost>,
    menu: Data,
    key: Rc<Cell<i32>>,
    repeated: Rc<Cell<i32>>,
    state: Rc<RefCell<Pal4Session>>,
    bridge: ComRc<shared::openpal4::comdef::IPal4MenuState>,
    audio_save_attempts: Rc<Cell<usize>>,
    minimap_skill_images: Rc<RefCell<Vec<(i64, String, String)>>>,
}

impl Harness {
    fn new() -> Self {
        Self::in_namespace("OpenPAL4")
    }

    fn in_namespace(namespace: &str) -> Self {
        Self::with_catalog(namespace, catalog())
    }

    fn with_catalog(namespace: &str, catalog: Rc<GameplayCatalog>) -> Self {
        let host = ScriptHost::new();
        host.set_script_assets(install_script_assets());
        let audio_save_attempts = Rc::new(Cell::new(0));
        let attempts = audio_save_attempts.clone();
        let minimap_skill_images: Rc<RefCell<Vec<(i64, String, String)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let skill_images = minimap_skill_images.clone();
        host.with_ctx_mut(|ctx| {
            ctx.register_host_function("test.pal4_audio_save_attempt".into(), move |_ctx| {
                attempts.set(attempts.get() + 1);
                Ok(())
            });
            ctx.register_host_function("test.pal4_minimap_skill_image".into(), move |ctx| {
                let frame = ctx.stack_frame_mut()?;
                let image = match frame.stack.pop().unwrap() {
                    Data::String(s) => s.to_string(),
                    _ => String::new(),
                };
                let set = match frame.stack.pop().unwrap() {
                    Data::String(s) => s.to_string(),
                    _ => String::new(),
                };
                let state = match frame.stack.pop().unwrap() {
                    Data::Int(v) => v,
                    _ => -1,
                };
                skill_images.borrow_mut().push((state, set, image));
                Ok(())
            });
        });
        let system_source = include_str!("fixtures/openpal4/system_menu.p7")
            .replace("self.game.save_audio_settings()", "record_audio_save(self)");
        host.add_binding(
            "yaobow.openpal4.system_menu",
            [
                system_source.as_str(),
                r#"
                @intrinsic(name="test.pal4_audio_save_attempt")
                fn audio_save_attempt();
                fn record_audio_save(menu: &SystemMenu) -> bool {
                    audio_save_attempt();
                    menu.game.save_audio_settings()
                }
                pub fn sidebar_background_visible(menu: &SystemMenu) -> bool {
                    menu.visible(menu.layout.find("kuang"))
                }
                pub fn record_portable_marker(menu: &SystemMenu) {
                    menu.portable_marker = &native.Sprite(9010,0.0,0.0,1.0,1.0);
                }
                pub fn record_system_marker(menu: &SystemMenu) {
                    menu.marker = &native.Sprite(9011,0.0,0.0,1.0,1.0);
                }
                pub fn record_system_thumbs(menu: &SystemMenu) {
                    menu.thumb = &native.Sprite(9300,0.0,0.0,1.0,1.0);
                    menu.thumb_highlight = &native.Sprite(9301,0.0,0.0,1.0,1.0);
                }
                "#,
            ]
            .concat(),
        );
        let game_menu_source = include_str!("fixtures/openpal4/game_menu.p7").replace(
            "self.minimap.image(\"BtnSkill\", ",
            "record_minimap_skill_image(self, ",
        );
        host.add_binding(
            "yaobow.openpal4.game_menu",
            [
                game_menu_source.as_str(),
                r#"
                @intrinsic(name="test.pal4_minimap_skill_image")
                fn log_minimap_skill_image(state: int, set: string, image: string);
                fn record_minimap_skill_image(menu: &GameMenu, state: int, set: string, image: string) {
                    log_minimap_skill_image(state, set, image);
                    menu.minimap.image("BtnSkill", state, set, image);
                }
                pub fn record_row_art(menu: &GameMenu) {
                    let mut sprites: array<&native.Sprite> = [];
                    for i in Range(0,19) {
                        let id = if i == 0 { 9203 } else { if i == 1 { 9001 } else {
                            if i == 2 { 9002 } else { if i == 16 { 9200 } else {
                            if i == 17 { 9201 } else { if i == 18 { 9202 } else { 0 } } } } } };
                        sprites.push(&native.Sprite(id,0.0,0.0,1.0,1.0));
                    }
                    menu.property_rows = &ListArt(sprites); menu.equipment_rows = menu.property_rows;
                }
                pub fn preview_item(menu: &GameMenu) -> int { menu.preview_item }
                pub fn slot_focus(menu: &GameMenu) -> int { menu.slot_focus }
                pub fn slot_highlight(menu: &GameMenu) -> int { menu.slot_highlight }
                pub fn open_actions(menu: &GameMenu, tab: int, item: int, x: float, y: float) {
                    menu.open_item_actions(tab,item,x,y);
                }
                pub fn record_property_titles(menu: &GameMenu) {
                    let mut sprites: array<&native.Sprite> = [];
                    for i in Range(0,6) {
                        sprites.push(&native.Sprite(9003+i,0.0,0.0,1.0,1.0));
                    }
                    menu.property_titles = sprites;
                }
                pub fn record_equipment_portraits(menu: &GameMenu) {
                    let mut portraits: array<&native.Sprite> = [];
                    for i in Range(0,4) {
                        portraits.push(&native.Sprite(9100+i,0.125,0.25,0.75,0.875));
                    }
                    menu.equipment_portraits = portraits;
                }
                pub fn record_status_role_art(menu: &GameMenu) {
                    menu.status_glows = [
                        &native.Sprite(9300,0.0,0.0,1.0,1.0),
                        &native.Sprite(9301,0.0,0.0,1.0,1.0),
                    ];
                    let mut names: array<&native.Sprite> = [];
                    for i in Range(0,12) {
                        names.push(&native.Sprite(9310+i,0.0,0.0,1.0,1.0));
                    }
                    menu.status_names = names;
                }
                pub fn record_minimap_hud_art(menu: &GameMenu) {
                    let mut frame: array<&native.Sprite> = [];
                    for i in Range(0,8) {
                        frame.push(&native.Sprite(9400+i,0.0,0.0,1.0,1.0));
                    }
                    menu.minimap_frame = frame;
                }
                pub fn record_forging_list_art(menu: &GameMenu) {
                    let mut sprites: array<&native.Sprite> = [];
                    for i in Range(0,22) {
                        sprites.push(&native.Sprite(9500+i,0.0,0.0,1.0,1.0));
                    }
                    menu.forging.list_sprites = sprites;
                }
                pub fn record_mission_list_art(menu: &GameMenu) {
                    let mut sprites: array<&native.Sprite> = [];
                    for i in Range(0,16) {
                        sprites.push(&native.Sprite(9600+i,0.0,0.0,1.0,1.0));
                    }
                    menu.mission.list_sprites = sprites;
                }
                pub fn record_help_art(menu: &GameMenu) {
                    let mut sprites: array<&native.Sprite> = [];
                    for i in Range(0,17) {
                        sprites.push(&native.Sprite(9700+i,0.0,0.0,1.0,1.0));
                    }
                    menu.help.sprites = sprites;
                }
                pub fn help_focus(menu: &GameMenu) -> int { menu.help.focus }
                pub fn help_active(menu: &GameMenu) -> int { if menu.help.active { 1 } else { 0 } }
                pub fn minimap_visible(menu: &GameMenu) -> int { if menu.minimap_visible { 1 } else { 0 } }
                pub fn prepare_minimap_for_test(menu: &GameMenu) { menu.prepare_minimap(); }
                "#,
            ]
            .concat(),
        );
        host.load_source(r#"
            import radiance;
            import scripting_services;
            import shared.openpal4;
            import yaobow.openpal4.game_menu;
            import yaobow.openpal4.native_layout;
            import yaobow.openpal4.system_menu;
            import radiance_scripting.ui as gui;
            fn anchor(layout: &native_layout.NativeLayout, name: string, x: float, y: float, w: float, h: float) {
                let mut names: array<string> = [];
                let mut parents: array<int> = [];
                let mut rects: array<gui.Rect> = [];
                for i in Range(0, layout.names.len()) {
                    names.push(layout.names[i]); parents.push(layout.parents[i]); rects.push(layout.rects[i]);
                }
                names.push(name); parents.push(-1); rects.push(gui.Rect(x,y,w,h));
                layout.names = names; layout.parents = parents; layout.rects = rects;
            }
            fn reparent(layout: &native_layout.NativeLayout, child: string, parent: string) {
                let mut parents: array<int> = [];
                for i in Range(0,layout.parents.len()) {
                    parents.push(if layout.names[i] == child { layout.find(parent) } else { layout.parents[i] });
                }
                layout.parents = parents;
            }
            pub fn make(game: &openpal4.IPal4MenuState, input: &scripting_services.IInputService) -> &game_menu.GameMenu {
                let menu = game_menu.make(game, input, null, null, null, null, null, null, null);
                anchor(menu.portrait, "BtnSystem", 715.0,15.0,68.0,68.0);
                anchor(menu.portrait, "BtnHelp", 674.0,4.0,36.0,36.0);
                anchor(menu.toolbar, "Role",16.0,524.0,97.0,76.0);
                anchor(menu.toolbar, "Property",118.0,524.0,97.0,76.0);
                anchor(menu.toolbar, "Equipment",219.0,524.0,97.0,76.0);
                anchor(menu.toolbar, "Magic",320.0,524.0,97.0,76.0);
                anchor(menu.toolbar, "Forging",420.0,524.0,97.0,76.0);
                anchor(menu.toolbar, "Task",520.0,524.0,97.0,76.0);
                anchor(menu.toolbar, "System",620.0,524.0,97.0,76.0);
                anchor(menu.forging.layout, "ButtonFound",724.0,165.0,65.0,65.0);
                anchor(menu.forging.layout, "ButtonSmithery",724.0,221.0,65.0,65.0);
                anchor(menu.forging.layout, "ButtonAddMagic",724.0,273.0,65.0,65.0);
                anchor(menu.forging.layout, "StaticEquipmentCaption",136.0,10.0,140.0,20.0);
                anchor(menu.forging.layout, "ListEquipment",39.0,35.0,306.0,189.0);
                anchor(menu.forging.layout, "ListPrescription",377.0,35.0,306.0,189.0);
                anchor(menu.forging.layout, "EditPrescriptionInfo",387.0,249.0,292.0,99.0);
                anchor(menu.forging.layout, "EditPrescriptionAttr",387.0,379.0,292.0,127.0);
                anchor(menu.forging.layout, "EditEquipmentInfo",57.0,249.0,292.0,99.0);
                anchor(menu.forging.layout, "EditEquipmentAttr",57.0,379.0,292.0,127.0);
                anchor(menu.forging.layout, "anniu1",484.0,478.0,92.0,23.0);
                anchor(menu.mission.layout, "BtnMission",724.0,165.0,65.0,65.0);
                anchor(menu.mission.layout, "BtnScenario",724.0,221.0,65.0,65.0);
                anchor(menu.mission.layout, "List",383.0,35.0,300.0,461.0);
                anchor(menu.mission.layout, "EditDescription",51.0,410.0,292.0,76.0);
                anchor(menu.mission.layout, "ListStory",53.0,35.0,300.0,461.0);
                anchor(menu.magic.layout, "BtnLeft",378.0,2.0,28.0,34.0);
                anchor(menu.magic.layout, "BtnRight",652.0,2.0,28.0,34.0);
                anchor(menu.magic.layout, "StaticRoleName",484.0,9.0,92.0,18.0);
                anchor(menu.magic.layout, "BtnStunt",724.0,165.0,65.0,65.0);
                anchor(menu.magic.layout, "BtnMagicWater",724.0,221.0,65.0,65.0);
                anchor(menu.magic.layout, "BtnMagicFire",724.0,276.0,65.0,65.0);
                anchor(menu.magic.layout, "BtnMagicThunder",724.0,332.0,65.0,65.0);
                anchor(menu.magic.layout, "BtnMagicAir",724.0,388.0,65.0,65.0);
                anchor(menu.magic.layout, "BtnMagicEarth",724.0,445.0,65.0,65.0);
                anchor(menu.magic.layout, "zi1",612.0,41.0,25.0,19.0);
                anchor(menu.magic.layout, "zia",505.0,244.0,25.0,19.0);
                anchor(menu.magic.layout, "zib",654.0,244.0,25.0,19.0);
                anchor(menu.magic.layout, "EditInfo",387.0,289.0,292.0,99.0);
                anchor(menu.magic.layout, "EditProp",387.0,420.0,292.0,73.0);
                let magic_row_y: array<float> = [66.0,95.0,124.0,153.0,182.0,211.0,240.0];
                let magic_digits: array<string> = ["0","1","2","3","4","5","6"];
                for row in Range(0,6) {
                    anchor(menu.magic.layout, "StaticMagicName"+magic_digits[row],415.0,magic_row_y[row],100.0,24.0);
                    anchor(menu.magic.layout, "BtnMagicPoint"+magic_digits[row],547.0,magic_row_y[row]-1.0,110.0,23.0);
                }
                for row in Range(0,7) {
                    anchor(menu.magic.layout, "BtnStunt"+magic_digits[row],423.0,magic_row_y[row],213.0,22.0);
                }
                anchor(menu.frame, "btnClose",754.0,554.0,40.0,40.0);
                anchor(menu.info, "staticTimeInfo",12.0,81.0,89.0,14.0);
                anchor(menu.info, "staticGameTimeInfo",12.0,124.0,89.0,14.0);
                anchor(menu.info, "btnHelp",754.0,8.0,36.0,36.0);
                anchor(menu.help.layout, "List1",76.0,111.0,194.0,375.0);
                anchor(menu.help.layout, "List2",293.0,111.0,213.0,375.0);
                anchor(menu.help.layout, "EditInfo",526.0,111.0,196.0,376.0);
                anchor(menu.help.layout, "ImgDisusedMask",249.0,111.0,20.0,374.0);
                anchor(menu.help.layout, "BtnClose",711.0,520.0,46.0,47.0);
                anchor(menu.status, "qi1",12.0,258.0,140.0,14.0);
                anchor(menu.status, "RolePanel1",65.0,6.0,148.0,492.0);
                anchor(menu.status, "RolePanel2",221.0,6.0,148.0,492.0);
                anchor(menu.status, "baise1",65.0,6.0,148.0,492.0);
                anchor(menu.status, "baise2",221.0,6.0,148.0,492.0);
                anchor(menu.status, "RoleName1",88.0,455.0,104.0,32.0);
                anchor(menu.status, "RoleName2",244.0,455.0,104.0,32.0);
                anchor(menu.minimap, "ImgMinimap",0.0,0.0,176.0,176.0);
                anchor(menu.minimap, "BtnMinimap",9.0,144.0,47.0,54.0);
                anchor(menu.minimap, "StaticScene",77.0,181.0,102.0,16.0);
                anchor(menu.properties, "PropertyList",377.0,35.0,306.0,189.0);
                anchor(menu.properties, "PropertyClassImage",0.0,0.0,51.0,236.0);
                anchor(menu.properties, "PropertyWindow",338.0,0.0,379.0,240.0);
                anchor(menu.properties, "PropertyText",484.0,9.0,92.0,20.0);
                anchor(menu.properties, "PropertyLeftArrowButton",378.0,2.0,28.0,34.0);
                anchor(menu.properties, "PropertyRightArrowButton",652.0,2.0,28.0,34.0);
                anchor(menu.properties, "NewProp",724.0,165.0,65.0,65.0);
                anchor(menu.properties, "PropCure",724.0,221.0,65.0,65.0);
                anchor(menu.properties, "Attack",724.0,276.0,65.0,65.0);
                anchor(menu.properties, "Auxiliary",724.0,332.0,65.0,65.0);
                anchor(menu.properties, "PropMaterial",724.0,388.0,65.0,65.0);
                anchor(menu.properties, "PropScenario",724.0,444.0,65.0,65.0);
                anchor(menu.properties, "PropertyDescription",387.0,250.0,292.0,99.0);
                anchor(menu.properties, "PropertyProp",387.0,381.0,292.0,73.0);
                anchor(menu.equipment, "List",379.0,35.0,304.0,135.0);
                anchor(menu.equipment, "StaticRoleName",415.0,1.0,206.0,27.0);
                anchor(menu.equipment, "BtnLeftArrow",379.0,0.0,30.0,30.0);
                anchor(menu.equipment, "BtnRightArrow",651.0,0.0,30.0,30.0);
                anchor(menu.equipment, "BtnEquipmentClass0",724.0,221.0,65.0,65.0);
                anchor(menu.equipment, "BtnEquipmentClass1",724.0,276.0,65.0,65.0);
                anchor(menu.equipment, "BtnEquipmentClass4",724.0,444.0,65.0,65.0);
                anchor(menu.equipment, "StaticDescription",387.0,196.0,292.0,73.0);
                anchor(menu.equipment, "StaticProperty",387.0,299.0,292.0,73.0);
                anchor(menu.equipment, "PropertyClassImage",0.0,0.0,51.0,236.0);
                anchor(menu.equipment, "PanelList",338.0,0.0,379.0,199.0);
                anchor(menu.equipment, "touxiang",12.0,333.0,169.0,185.0);
                for i in Range(0,4) {
                    anchor(menu.equipment,"ImgRole"+if i == 0 { "0" } else { if i == 1 { "1" } else { if i == 2 { "2" } else { "3" } } },18.0,342.0,152.0,185.0);
                }
                anchor(menu.equipment, "ImageRoleEquip1",378.0,401.0,138.0,24.0);
                anchor(menu.equipment, "ImageRoleEquip4",540.0,401.0,138.0,24.0);
                anchor(menu.equipment, "ImageRoleEquip2",377.0,442.0,138.0,24.0);
                anchor(menu.equipment, "ImageRoleEquip3",540.0,442.0,138.0,24.0);
                anchor(menu.equipment, "ImageRoleEquip5",378.0,482.0,138.0,24.0);
                anchor(menu.equipment, "ImageRoleEquip6",540.0,482.0,138.0,24.0);
                let stat_names: array<string> = ["1","2","3","4","5","6","7","8","9","10"];
                let stat_y: array<float> = [392.0,417.0,442.0,467.0,492.0,391.0,417.0,442.0,468.0,493.0];
                for i in Range(0,10) {
                    anchor(menu.equipment, "StaticAttr"+stat_names[i],if i < 5 { 189.0 } else { 283.0 },stat_y[i],72.0,23.0);
                }
                anchor(menu.system.portable, "List",79.0,81.0,636.0,393.0);
                anchor(menu.system.portable, "BtnClose",754.0,554.0,40.0,40.0);
                anchor(menu.system.portable, "ImgSelectMask",156.0,476.0,119.0,88.0);
                anchor(menu.system.portable, "StaticMask",194.0,519.0,42.0,17.0);
                let page_x: array<float> = [82.0,146.0,208.0,271.0,334.0,397.0,460.0,523.0,587.0,651.0];
                let page_digits: array<string> = ["0","1","2","3","4","5","6","7","8","9"];
                for page in Range(0,10) {
                    anchor(menu.system.portable,"BtnLoad"+page_digits[page],page_x[page],499.0,64.0,51.0);
                }
                anchor(menu.system.layout, "List",43.0,38.0,636.0,393.0);
                anchor(menu.system.layout, "kuang",720.0,163.0,80.0,374.0);
                anchor(menu.system.layout, "BtnSaveData",743.0,187.0,52.0,52.0);
                anchor(menu.system.layout, "BtnLoadData",729.0,278.0,52.0,52.0);
                anchor(menu.system.layout, "BtnSystemSetting",744.0,360.0,52.0,52.0);
                anchor(menu.system.layout, "BtnExit",732.0,437.0,60.0,60.0);
                anchor(menu.system.layout, "ScroolAudio1",254.0,38.0,323.0,38.0);
                anchor(menu.system.layout, "ScroolAudio2",255.0,76.0,323.0,38.0);
                anchor(menu.system.layout, "SettingWindow1",41.0,126.0,642.0,135.0);
                anchor(menu.system.layout, "BtnSeq1",152.0,169.0,79.0,32.0);
                anchor(menu.system.layout, "BtnSeq2",233.0,169.0,79.0,32.0);
                anchor(menu.system.layout, "BtnSeq3",314.0,169.0,79.0,32.0);
                anchor(menu.system.layout, "BtnAuto1",152.0,210.0,79.0,32.0);
                anchor(menu.system.layout, "BtnAuto2",233.0,210.0,79.0,32.0);
                anchor(menu.system.layout, "BtnAuto3",314.0,210.0,79.0,32.0);
                anchor(menu.system.layout, "BtnClip1",502.0,169.0,79.0,32.0);
                anchor(menu.system.layout, "BtnClip2",583.0,169.0,79.0,32.0);
                anchor(menu.system.layout, "BtnIntro1",502.0,210.0,79.0,32.0);
                anchor(menu.system.layout, "BtnIntro2",583.0,210.0,79.0,32.0);
                anchor(menu.system.layout, "SettingWindow2",41.0,259.0,641.0,227.0);
                let stat_ids: array<string> = ["1","2","3","4","5","6","7","8","9","10","11","12","13","14"];
                for i in Range(0,7) {
                    let y = 298.0 + (i as float) * 24.0;
                    anchor(menu.system.layout, "StaticInfo" + stat_ids[i], 131.0, y, 220.0, 23.0);
                    anchor(menu.system.layout, "StaticInfo" + stat_ids[i + 7], 431.0, y, 230.0, 23.0);
                }
                anchor(menu.system.layout, "ImgDataMask",119.0,433.0,119.0,88.0);
                anchor(menu.system.layout, "StaticDataMask",157.0,476.0,42.0,17.0);
                let system_page_x: array<float> = [45.0,109.0,171.0,234.0,297.0,360.0,423.0,486.0,550.0,614.0];
                for i in Range(0,10) {
                    anchor(menu.system.layout, "BtnData"+if i==0 { "0" } else {
                        let digits: array<string> = ["0","1","2","3","4","5","6","7","8","9"]; digits[i]
                    },system_page_x[i],456.0,64.0,51.0);
                }
                anchor(menu.system.dialog, "BtYes",43.0,77.0,60.0,26.0);
                anchor(menu.system.dialog, "BtNo",172.0,77.0,60.0,26.0);
                anchor(menu.system.dialog, "BtOk",107.0,77.0,60.0,26.0);
                anchor(menu.actions.dialog, "BtYes",43.0,77.0,60.0,26.0);
                anchor(menu.actions.dialog, "BtNo",172.0,77.0,60.0,26.0);
                anchor(menu.actions.dialog, "BtOk",107.0,77.0,60.0,26.0);
                anchor(menu.forging.dialog, "BtYes",43.0,77.0,60.0,26.0);
                anchor(menu.forging.dialog, "BtNo",172.0,77.0,60.0,26.0);
                anchor(menu.forging.dialog, "BtOk",107.0,77.0,60.0,26.0);
                let digits: array<string> = ["0","1","2","3"];
                for role in Range(0,4) {
                    let x = 19.0+(role as float)*166.0;
                    anchor(menu.actions.targets,"PanelRole"+digits[role],x,86.0,166.0,336.0);
                    anchor(menu.actions.targets,"BtnRole"+digits[role],x+17.0,126.0,129.0,257.0);
                    anchor(menu.actions.targets,"StaticHp"+digits[role],x+50.0,313.0,80.0,14.0);
                    reparent(menu.actions.targets,"StaticHp"+digits[role],"PanelRole"+digits[role]);
                }
                anchor(menu.actions.targets,"PanelClose",282.0,411.0,129.0,54.0);
                anchor(menu.actions.targets,"BtnClose",328.0,418.0,40.0,40.0);
                reparent(menu.actions.targets,"BtnClose","PanelClose");
                menu
            }
            pub fn tick(menu: &game_menu.GameMenu) -> int { menu.tick(); menu.selected }
            pub fn first(menu: &game_menu.GameMenu) -> int { menu.first }
            pub fn role(menu: &game_menu.GameMenu) -> int { menu.role }
            pub fn category(menu: &game_menu.GameMenu) -> int { menu.category }
            pub fn sidebar_background_visible(menu: &game_menu.GameMenu) -> bool {
                system_menu.sidebar_background_visible(menu.system)
            }
            pub fn record_portable_marker(menu: &game_menu.GameMenu) {
                system_menu.record_portable_marker(menu.system)
            }
            pub fn record_system_marker(menu: &game_menu.GameMenu) {
                system_menu.record_system_marker(menu.system)
            }
            pub fn record_system_thumbs(menu: &game_menu.GameMenu) {
                system_menu.record_system_thumbs(menu.system)
            }
            pub fn save_page(menu: &game_menu.GameMenu) -> int { menu.system.page }
            pub fn scroll(menu: &game_menu.GameMenu) -> float { menu.scroll_y }
            pub fn action_mode(menu: &game_menu.GameMenu) -> int { menu.actions.mode }
            pub fn action_item(menu: &game_menu.GameMenu) -> int { menu.actions.item }
            pub fn open_actions(menu: &game_menu.GameMenu, tab: int, item: int, x: float, y: float) {
                game_menu.open_actions(menu,tab,item,x,y);
            }
            pub fn preview_item(menu: &game_menu.GameMenu) -> int { game_menu.preview_item(menu) }
            pub fn slot_focus(menu: &game_menu.GameMenu) -> int { game_menu.slot_focus(menu) }
            pub fn slot_highlight(menu: &game_menu.GameMenu) -> int { game_menu.slot_highlight(menu) }
            pub fn record_row_art(menu: &game_menu.GameMenu) { game_menu.record_row_art(menu); }
            pub fn record_property_titles(menu: &game_menu.GameMenu) { game_menu.record_property_titles(menu); }
            pub fn record_equipment_portraits(menu: &game_menu.GameMenu) { game_menu.record_equipment_portraits(menu); }
            pub fn record_status_role_art(menu: &game_menu.GameMenu) { game_menu.record_status_role_art(menu); }
            pub fn record_minimap_hud_art(menu: &game_menu.GameMenu) { game_menu.record_minimap_hud_art(menu); }
            pub fn record_forging_list_art(menu: &game_menu.GameMenu) { game_menu.record_forging_list_art(menu); }
            pub fn record_mission_list_art(menu: &game_menu.GameMenu) { game_menu.record_mission_list_art(menu); }
            pub fn record_help_art(menu: &game_menu.GameMenu) { game_menu.record_help_art(menu); }
            pub fn help_focus(menu: &game_menu.GameMenu) -> int { game_menu.help_focus(menu) }
            pub fn help_active(menu: &game_menu.GameMenu) -> int { game_menu.help_active(menu) }
            pub fn minimap_visible(menu: &game_menu.GameMenu) -> int { game_menu.minimap_visible(menu) }
            pub fn prepare_minimap_for_test(menu: &game_menu.GameMenu) { game_menu.prepare_minimap_for_test(menu); }
            pub fn frame(menu: &game_menu.GameMenu, ui: &radiance.IUiHost, x: float, y: float, down: bool) -> int {
                menu.paint_at(ui, x, y, down); menu.selected
            }
        "#).expect("PAL4 menu must compile");
        let mut session = Pal4Session::from_state(
            shared::openpal4::states::persistent_state::Pal4PersistentState::new(namespace.into()),
        );
        session.install_catalog(catalog.clone()).unwrap();
        session.set_menu_host_available(true);
        session.state_mut().set_player_locked(false);
        session.state_mut().player_mut(0).hp = 10;
        for id in [3100, 3001, 3000] {
            session.state_mut().add_property(id, 2, &catalog).unwrap();
        }
        session
            .state_mut()
            .add_player_equip(0, 3501, &catalog)
            .unwrap();
        session.state_mut().add_equipment(3502, 1);
        let state = Rc::new(RefCell::new(session));
        let bridge = Pal4MenuState::create(state.clone());
        bridge.inner::<Pal4MenuState>().set_available(true);
        let key = Rc::new(Cell::new(-1));
        let repeated = Rc::new(Cell::new(-1));
        let input: ComRc<IInputService> = ComRc::from_object(TestInput {
            key: key.clone(),
            repeated: repeated.clone(),
        });
        let game_id = host.intern(bridge.clone());
        let input_id = host.intern(input);
        let game = host
            .foreign_box("shared.openpal4.comdef.IPal4MenuState", game_id)
            .unwrap();
        let input = host
            .foreign_box("radiance_scripting.comdef.services.IInputService", input_id)
            .unwrap();
        let menu = host.call_returning_data("make", vec![game, input]).unwrap();
        host.root(menu.clone());
        Self {
            host,
            menu,
            key,
            repeated,
            state,
            bridge,
            audio_save_attempts,
            minimap_skill_images,
        }
    }
    fn key(&self, key: i32) {
        self.key.set(key);
        self.host
            .call_returning_data("tick", vec![self.menu.clone()])
            .unwrap();
        self.key.set(-1);
    }
    fn frame(&self, ui: Data, x: f64, y: f64, down: bool) {
        self.host
            .call_returning_data(
                "frame",
                vec![
                    self.menu.clone(),
                    ui,
                    Data::Float(x),
                    Data::Float(y),
                    Data::Int(down as i64),
                ],
            )
            .unwrap_or_else(|error| panic!("menu frame ({x}, {y}, down={down}) failed: {error:?}"));
    }

    fn click(&self, ui: &Data, x: f64, y: f64) {
        self.frame(ui.clone(), x, y, true);
        self.frame(ui.clone(), x, y, false);
    }
    fn action_mode(&self) -> i64 {
        match self
            .host
            .call_returning_data("action_mode", vec![self.menu.clone()])
            .unwrap()
        {
            Data::Int(mode) => mode,
            _ => panic!("action mode must be an integer"),
        }
    }
}

struct SystemSaves(std::path::PathBuf);
impl SystemSaves {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self(std::env::temp_dir().join(format!(
            "yaobow-pal4-system-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )))
    }
    fn namespace(&self) -> &str {
        self.0.to_str().unwrap()
    }
}
impl Drop for SystemSaves {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
}

#[test]
fn system_page_labels_use_native_button_metrics_and_reparented_selection_marker() {
    for (width, height, ox, scale) in [
        (800, 600, 0.0_f64, 1.0_f64),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        h.host
            .call_void("record_system_marker", vec![h.menu.clone()])
            .unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let original = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let assert_no_heading = || {
            assert!(
                !recorder.calls.borrow().iter().any(|call| matches!(
                    call, UiCall::TextAt { x, y, .. }
                    if *x >= (ox+51.*scale) as f32 && *x < (ox+720.*scale) as f32
                        && *y >= 0. && *y < (35.*scale) as f32
                )),
                "System uses its authored vertical image title, not a second text heading"
            );
        };
        let assert_page = |selected| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            assert_no_heading();
            let calls = recorder.calls.borrow();
            let page_x = [45., 109., 171., 234., 297., 360., 423., 486., 550., 614.];
            for (page, left) in page_x.into_iter().enumerate() {
                let text = format!("{}~{}", page * 10 + 1, page * 10 + 10);
                let chosen = page == selected;
                let (x, y, w, height) = if chosen {
                    (left + 8., 474., 42., 17.)
                } else {
                    (left, 456., 64., 51.)
                };
                let left = ox + x * scale;
                let right = ox + (x + w) * scale;
                let top = y * scale;
                let bottom = (y + height) * scale;
                let expected_x =
                    ((left.round() + right.round() - text.len() as f64 * 6.5 * scale) / 2.).round();
                let expected_y = top + ((height - 13.) * scale / 2.).round();
                let labels: Vec<_> = calls
                    .iter()
                    .enumerate()
                    .filter(|(_, call)| matches!(call, UiCall::TextAt { s, .. } if s == &text))
                    .collect();
                assert_eq!(labels.len(), 1);
                let (index, label) = labels[0];
                assert!(
                    matches!(
                        label, UiCall::TextAt { x, y, size: Some(size), r, g, b, a, .. }
                        if (*x as f64-expected_x).abs()<0.001 && (*y as f64-expected_y).abs()<0.001
                            && (*size as f64-13.*scale).abs()<0.001
                            && (*r,*g,*b,*a)==(0.,0.,0.,1.)
                    ),
                    "{text}, selected page {selected}: {label:?}"
                );
                assert!(matches!(
                    calls[index - 1],
                    UiCall::NativeTextStyle {
                        font_idx: 1,
                        width: 0.,
                        line_space: 0.
                    }
                ));
                let clip = calls[..index]
                    .iter()
                    .rev()
                    .find_map(|call| match call {
                        UiCall::ClipRect { x0, y0, x1, y1 } => Some([*x0, *y0, *x1, *y1]),
                        _ => None,
                    })
                    .unwrap();
                assert!(
                    clip.into_iter()
                        .zip([left, top, right, bottom])
                        .all(|(got, want)| (got as f64 - want).abs() < 0.001)
                );
            }
            let marker: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id: 9011,
                        x0,
                        y0,
                        x1,
                        y1,
                        ..
                    } => Some([*x0, *y0, *x1, *y1]),
                    _ => None,
                })
                .collect();
            assert_eq!(marker.len(), 1);
            assert!(
                marker[0]
                    .into_iter()
                    .zip([
                        ox + (page_x[selected] - 30.) * scale,
                        431. * scale,
                        ox + (page_x[selected] + 89.) * scale,
                        519. * scale,
                    ])
                    .all(|(got, want)| (got as f64 - want).abs() < 0.001)
            );
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                original
            );
        };
        assert_page(0);
        h.click(&ui, ox + 646. * scale, 481. * scale);
        assert_page(9);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        assert_page(9);
        h.click(&ui, ox + 75. * scale, 481. * scale);
        assert_page(0);
        h.click(&ui, ox + 760. * scale, 385. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(!recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::ImageRect {
                texture_com_id: 9011,
                ..
            }
        ) || matches!(call, UiCall::TextAt { s, .. } if s == "1~10")));
        assert_no_heading();
        h.click(&ui, ox + 760. * scale, 465. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert_no_heading();
        for fabricated in ["返回标题画面", "退出游戏"] {
            assert!(
                !recorder
                    .calls
                    .borrow()
                    .iter()
                    .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == fabricated)),
                "native Exit opens CommonDialog directly without fabricated page buttons"
            );
        }
        assert!(recorder.calls.borrow().iter().any(|call| matches!(
            call,
            UiCall::TextAt { s, r, g, b, .. }
                if s == "标题界面" && *r == 1. && (*g - 187. / 255.).abs() < 0.0001 && *b == 0.
        )));
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        assert_page(0);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            original
        );
    }
}

#[test]
fn system_pages_distinguish_empty_corrupt_and_valid_saves_and_gate_overwrites() {
    let saves = SystemSaves::new();
    let h = Harness::in_namespace(saves.namespace());
    h.state
        .borrow_mut()
        .state_mut()
        .set_scene("M02".into(), "1".into());
    h.state.borrow().state().try_save(1).unwrap();
    h.state.borrow().state().try_save(100).unwrap();
    std::fs::write(saves.0.join("Save").join("2.json"), b"broken save").unwrap();
    assert!(h.bridge.open(6));
    h.key(-1);
    assert_eq!(
        (
            h.bridge.slot_state(1),
            h.bridge.slot_state(2),
            h.bridge.slot_state(3)
        ),
        (1, 2, 0)
    );
    assert!(h.bridge.slot_summary(100).contains("M02"));
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(1600, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 500., 85.);
    assert!(
        !h.bridge.system_busy(),
        "occupied slots must not save before confirmation"
    );
    h.click(&ui, 1060., 560.);
    h.click(&ui, 1174., 574.);
    assert_eq!(
        h.bridge.active_tab(),
        6,
        "confirmation must block tabs and close"
    );
    h.key(38);
    assert_eq!(
        h.bridge.active_tab(),
        6,
        "Escape cancels the confirmation, not the menu"
    );
    h.key(41);
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 0., 0., false);
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "11"))
    );
    for _ in 0..8 {
        h.key(41);
    }
    for _ in 0..9 {
        h.key(42);
    }
    h.key(0);
    assert!(!h.bridge.system_busy());
    h.click(&ui, 400. + 263.5 + 65., 230. + 90.);
    assert!(
        h.bridge.system_busy(),
        "explicit checkmark submits the occupied slot"
    );
}

#[test]
fn native_save_rows_show_snapshot_details_and_scroll_to_the_selected_slot() {
    let saves = SystemSaves::new();
    let h = Harness::in_namespace(saves.namespace());
    {
        let mut session = h.state.borrow_mut();
        let state = session.state_mut();
        state.set_scene("M02".into(), "3".into());
        state.player_mut(0).level = 22;
        state.advance_play_time(3661.);
        state.add_quest_percentage(42);
        state.try_save(2).unwrap();
        state.try_save(10).unwrap();
    }
    assert!(h.bridge.open(6));
    h.key(-1);
    let snapshot = h.bridge.save_slots();
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui.clone(), 0., 0., false);
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "22级"))
    );
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "01:01:01"))
    );
    h.click(&ui, 660., 419.);
    h.key(-1);
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 0., 0., false);
    assert!(
        !recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "1")),
        "mouse scrolling must persist on an idle tick"
    );
    h.key(40);
    recorder.set_mouse_wheel(-1.);
    h.frame(ui.clone(), 400., 170., false);
    recorder.set_mouse_wheel(0.);
    h.key(-1);
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 400., 170., false);
    assert!(
        !recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "1")),
        "wheel scrolling must persist on an idle tick"
    );
    h.key(40);
    h.click(&ui, 400., 170.);
    assert!(
        !h.bridge.system_busy(),
        "selecting a different row must not save or load"
    );
    for _ in 0..8 {
        h.key(42);
    }
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 0., 0., false);
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "10"))
    );
    assert!(
        !recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "1"))
    );
    h.state.borrow_mut().state_mut().player_mut(0).level = 23;
    h.state.borrow().state().try_save(10).unwrap();
    h.bridge.refresh_slots();
    assert_eq!(h.bridge.save_slots().level(10), 23);
    assert_eq!(
        snapshot.level(10),
        22,
        "refresh must not change a live snapshot"
    );
}

#[test]
fn portable_save_returns_to_inventory_and_spends_once_even_when_cancelled() {
    let saves = SystemSaves::new();
    let h = Harness::in_namespace(saves.namespace());
    let catalog = h.state.borrow().catalog();
    h.state
        .borrow_mut()
        .state_mut()
        .add_property(3182, 2, &catalog)
        .unwrap();
    h.key(38);
    h.key(28);
    assert!(h.bridge.can_use(0, 3182));
    // The newest backpack row is the portable-save item.
    h.key(0);
    assert_eq!(h.bridge.active_tab(), 6);
    assert_eq!(h.bridge.item_quantity(3182), 1);
    assert!(
        !h.bridge.use_item(0, 3182),
        "no repeated use after switching tabs"
    );
    h.key(-1);
    h.key(38);
    assert_eq!(h.bridge.active_tab(), 1);
    assert!(matches!(
        h.host
            .call_returning_data("category", vec![h.menu.clone()])
            .unwrap(),
        Data::Int(-1)
    ));
    assert_eq!(
        h.bridge.item_quantity(3182),
        1,
        "cancelling does not refund native use"
    );
    h.key(38);
    assert_eq!(h.bridge.active_tab(), -1);
    assert!(
        !saves.0.join("Save").exists(),
        "opening save UI does not create a save"
    );
}

#[test]
fn portable_save_holds_inventory_browsing_until_dismissed_then_rebuilds_the_same_category() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for quantity in [1, 2] {
            let saves = SystemSaves::new();
            let mut custom = catalog();
            if quantity == 2 {
                let definitions = Rc::get_mut(&mut custom).unwrap();
                definitions.properties.get_mut(&3182).unwrap().description =
                    "Portable detail".into();
                for id in 3168..3182 {
                    let mut item = definitions.properties[&3100].clone();
                    item.id = id;
                    item.category = 2;
                    definitions.properties.insert(id, item);
                }
            }
            let h = Harness::with_catalog(saves.namespace(), custom.clone());
            {
                let mut session = h.state.borrow_mut();
                session
                    .state_mut()
                    .add_property(3182, quantity, &custom)
                    .unwrap();
                if quantity == 2 {
                    for id in 3168..3182 {
                        session.state_mut().add_property(id, 2, &custom).unwrap();
                    }
                }
                session.state().try_save(2).unwrap();
            }
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            h.host
                .call_void("record_portable_marker", vec![h.menu.clone()])
                .unwrap();
            h.key(38);
            h.key(28);
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            h.frame(ui.clone(), 0., 0., false);
            let value = |name| {
                h.host
                    .call_returning_data(name, vec![h.menu.clone()])
                    .unwrap()
            };
            let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
            let category = 2;
            click(750., 360.);
            if quantity == 1 {
                assert_eq!(h.bridge.inventory_count(1, 2), 1);
                click(410., 70.);
                assert_eq!(h.action_mode(), 0);
                click(440., 85.);
            } else {
                assert_eq!(h.bridge.inventory_item(1, 2, 14), 3182);
                h.key(41);
                h.key(41);
                h.key(41);
                recorder.set_mouse_wheel(0.5);
                h.frame(ui.clone(), ox + 660. * scale, 150. * scale, false);
                recorder.set_mouse_wheel(0.);
                assert!(matches!(value("scroll"), Data::Float(y) if (y-233.85).abs()<0.001));
                h.key(51);
                assert_eq!(h.action_mode(), 0);
                click(430., 115.);
            }
            assert!(h.bridge.portable_save_active());
            assert_eq!(h.bridge.item_quantity(3182), quantity - 1);
            assert_eq!(h.bridge.active_tab(), 6);
            h.key(-1);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let source_y = if quantity == 1 { 71. } else { 215.15 };
            let first_width: f64 = 153. * scale;
            let value_x = ox + 386. * scale + (first_width + 0.5).trunc();
            assert!(
                recorder.calls.borrow().iter().any(|call| matches!(
                    call,
                    UiCall::TextAt { x, y, s, .. }
                        if (*x as f64-value_x).abs()<0.001
                            && (*y as f64-source_y*scale).abs()<0.001
                            && s == &quantity.to_string()
                )),
                "the translucent SaveWindow retains the pre-use inventory quantity"
            );
            assert!(
                recorder.calls.borrow().iter().any(|call| matches!(
                    call,
                    UiCall::ClipRect { x0, y0, x1, y1 }
                        if (*x0 as f64-(ox+79.*scale)).abs()<0.001
                            && (*y0 as f64-81.*scale).abs()<0.001
                            && (*x1 as f64-(ox+715.*scale)).abs()<0.001
                            && (*y1 as f64-474.*scale).abs()<0.001
                )),
                "portable saves use the authored standalone list, not the System list"
            );
            assert!(
                recorder.calls.borrow().iter().any(|call| matches!(
                    call,
                    UiCall::ImageRect { texture_com_id: 9010, x0, y0, x1, y1, .. }
                        if (*x0 as f64-(ox+52.*scale)).abs()<0.001
                            && (*y0 as f64-474.*scale).abs()<0.001
                            && (*x1 as f64-(ox+171.*scale)).abs()<0.001
                            && (*y1 as f64-562.*scale).abs()<0.001
                )),
                "the native page marker uses the verified (-30,-25) button offset"
            );
            assert!(matches!(value("sidebar_background_visible"), Data::Int(0)));
            let assert_label = |text: &str, x: f64, y: f64, clip: [f64; 4]| {
                let calls = recorder.calls.borrow();
                let labels: Vec<_> = calls
                    .iter()
                    .enumerate()
                    .filter(|(_, call)| matches!(call, UiCall::TextAt { s, .. } if s == text))
                    .collect();
                assert_eq!(labels.len(), 1, "one label per native page button");
                let (index, call) = labels[0];
                assert!(
                    matches!(call, UiCall::TextAt { x: px, y: py, size: Some(size), r, g, b, a, .. }
                        if (*px as f64-x).abs()<0.001 && (*py as f64-y).abs()<0.001
                            && (*size as f64-13.*scale).abs()<0.001
                            && (*r,*g,*b,*a)==(0.,0.,0.,1.)),
                    "{text}: native black system-font label at ({x},{y}), got {call:?}"
                );
                assert!(matches!(
                    calls[index - 1],
                    UiCall::NativeTextStyle {
                        font_idx: 1,
                        width: 0.,
                        line_space: 0.
                    }
                ));
                assert!(
                    calls[..index]
                        .iter()
                        .rev()
                        .find_map(|call| match call {
                            UiCall::ClipRect { x0, y0, x1, y1 } => Some([*x0, *y0, *x1, *y1]),
                            _ => None,
                        })
                        .unwrap()
                        .iter()
                        .zip(clip)
                        .all(|(got, want)| (*got as f64 - want).abs() < 0.001)
                );
            };
            assert_label(
                "1~10",
                (ox + 90. * scale).round(),
                517. * scale + (2. * scale).round(),
                [
                    ox + 90. * scale,
                    517. * scale,
                    ox + 132. * scale,
                    534. * scale,
                ],
            );
            assert_label(
                "91~100",
                ((ox + 651. * scale).round() / 2. + (ox + 715. * scale).round() / 2.
                    - 19.5 * scale)
                    .round(),
                499. * scale + (19. * scale).round(),
                [
                    ox + 651. * scale,
                    499. * scale,
                    ox + 715. * scale,
                    550. * scale,
                ],
            );
            assert!(matches!(value("category"), Data::Int(c) if c == category));
            if quantity == 2 {
                assert!(matches!(value("scroll"), Data::Float(y) if (y-233.85).abs()<0.001));
            }
            let expected = serde_json::to_value(h.state.borrow().state()).unwrap();
            click(683., 525.);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            assert_label(
                "91~100",
                (ox + 659. * scale).round(),
                517. * scale + (2. * scale).round(),
                [
                    ox + 659. * scale,
                    517. * scale,
                    ox + 701. * scale,
                    534. * scale,
                ],
            );
            assert_label(
                "1~10",
                ((ox + 82. * scale).round() / 2. + (ox + 146. * scale).round() / 2. - 13. * scale)
                    .round(),
                499. * scale + (19. * scale).round(),
                [
                    ox + 82. * scale,
                    499. * scale,
                    ox + 146. * scale,
                    550. * scale,
                ],
            );
            click(178., 525.);
            assert!(matches!(value("save_page"), Data::Int(1)));
            click(110., 525.);
            assert!(matches!(value("save_page"), Data::Int(0)));
            let gains = (h.bridge.audio_volume(true), h.bridge.audio_volume(false));
            for tab in [0, 1, 2, 6] {
                assert!(
                    !h.bridge.open(tab),
                    "portable SaveWindow is not System navigation"
                );
            }
            for action in [1, 2, 3] {
                assert!(!h.bridge.system_action(action, 2));
            }
            assert!(!h.bridge.set_audio_volume(true, 0.2));
            assert!(!h.bridge.set_audio_volume(false, 0.3));
            assert!(!h.bridge.save_audio_settings());
            assert_eq!(
                (h.bridge.audio_volume(true), h.bridge.audio_volume(false)),
                gains
            );
            click(250., 560.);
            for (x, y) in [(755., 210.), (755., 300.), (765., 385.), (760., 460.)] {
                click(x, y);
                assert_eq!(h.bridge.active_tab(), 6);
            }
            h.key(0);
            assert!(
                !h.bridge.system_busy(),
                "portable empty slot also requires explicit confirmation"
            );
            h.key(38);
            assert_eq!(h.bridge.active_tab(), 6);
            h.key(42);
            h.key(0);
            assert!(!h.bridge.system_busy(), "occupied slot asks before saving");
            h.key(38);
            assert_eq!(
                h.bridge.active_tab(),
                6,
                "confirmation cancel must not return to inventory"
            );
            if quantity == 2 {
                assert!(matches!(value("scroll"), Data::Float(y) if (y-233.85).abs()<0.001));
                h.key(38);
            } else {
                h.frame(ui.clone(), 0., 0., false);
                click(774., 574.);
            }
            assert_eq!(h.bridge.active_tab(), 1);
            assert!(!h.bridge.portable_save_active());
            assert!(matches!(value("category"), Data::Int(c) if c == category));
            assert!(matches!(value("scroll"), Data::Float(y) if y == 0.));
            assert!(matches!(value("first"), Data::Int(0)));
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
            assert!(
                !recorder.calls.borrow().iter().any(|call| matches!(
                    call,
                    UiCall::Image {
                        texture_com_id: 9001,
                        ..
                    }
                )),
                "return clears the pointer-selection marker"
            );
            let first = h.bridge.inventory_item(1, category as i32, 0);
            h.key(51);
            assert_eq!(h.action_mode(), if first > 0 { 0 } else { -1 });
            if first > 0 {
                assert!(matches!(value("action_item"), Data::Int(id) if id == first as i64));
                h.key(38);
            }
            let mut expected_after_hide = expected.clone();
            if quantity == 2 && category >= 0 {
                expected_after_hide["property_use_cache"][category as usize] = 3182.into();
            }
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                expected_after_hide
            );
            if quantity == 2 {
                assert_eq!(
                    first, 3182,
                    "the used-item cache now prefixes this category"
                );
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                assert!(matches!(value("first"), Data::Int(0)));
                h.key(51);
                assert_eq!(h.action_mode(), 0);
                click(430., 115.);
                assert_eq!(h.bridge.active_tab(), 6);
                assert_eq!(h.bridge.item_quantity(3182), 0);
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), 0., 0., false);
                assert!(
                    recorder.calls.borrow().iter().any(|call| matches!(
                        call, UiCall::TextAt { s, .. } if s == &custom.properties[&3182].description
                    )),
                    "cached focus retains its description even after its last copy is consumed"
                );
                h.key(38);
                assert_eq!(h.bridge.active_tab(), 1);
                assert!(matches!(value("category"), Data::Int(c) if c == category));
            }
            assert!(
                h.bridge.open(6),
                "ordinary System navigation works after the return"
            );
            h.key(-1);
            assert!(matches!(value("sidebar_background_visible"), Data::Int(1)));
            h.key(38);
            assert_eq!(h.bridge.active_tab(), -1);
        }
    }
}

#[test]
fn portable_save_confirmations_preserve_native_highlighting_without_saving_or_dismissing() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        {
            let mut session = h.state.borrow_mut();
            let catalog = session.catalog();
            session.state_mut().add_property(3182, 1, &catalog).unwrap();
            session.state().try_save(2).unwrap();
        }
        let occupied = saves.0.join("Save").join("2.json");
        let original = std::fs::read(&occupied).unwrap();
        assert!(h.bridge.open(1));
        assert!(h.bridge.use_item(0, 3182));
        h.key(-1);
        let expected = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.frame(ui.clone(), 0., 0., false);
        for action in ["储存进度", "覆盖这个进度"] {
            h.key(0);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let runs: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt {
                        x,
                        y,
                        r,
                        g,
                        b,
                        a,
                        s,
                        ..
                    } if ["确定要", action, "吗？"].contains(&s.as_str()) => {
                        Some((*x, *y, *r, *g, *b, *a, s.clone()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(runs.len(), 3);
            let mut advance = 0.;
            for (index, text) in ["确定要", action, "吗？"].iter().enumerate() {
                let (x, y, r, g, b, a, s) = &runs[index];
                assert_eq!(s, text);
                assert!((*x as f64 - (ox + (285.5 + advance) * scale)).abs() < 0.001);
                assert!((*y as f64 - 248. * scale).abs() < 0.001);
                assert_eq!((*r, *a), (1., 1.));
                if index == 1 {
                    assert!((*g - 187. / 255.).abs() < 0.0001);
                    assert_eq!(*b, 0.);
                } else {
                    assert_eq!((*g, *b), (1., 1.));
                }
                advance += text.chars().count() as f64 * 13.;
            }
            h.key(0);
            h.key(51);
            assert!(
                !h.bridge.system_busy(),
                "text repaint/keys cannot confirm a save"
            );
            h.click(&ui, ox + 774. * scale, 574. * scale);
            assert_eq!(h.bridge.active_tab(), 6, "confirmation blocks native close");
            h.click(&ui, ox + 455.5 * scale, 320. * scale);
            assert_eq!(h.bridge.active_tab(), 6, "No keeps the browser open");
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                expected
            );
            h.key(42);
        }
        assert!(!saves.0.join("Save").join("1.json").exists());
        assert_eq!(std::fs::read(occupied).unwrap(), original);
        h.key(38);
        assert_eq!(h.bridge.active_tab(), 1);
        assert_eq!(h.bridge.item_quantity(3182), 0);
    }
}

#[test]
fn portable_save_respects_story_locks_menu_grants_and_live_availability() {
    let h = Harness::new();
    let catalog = h.state.borrow().catalog();
    h.state
        .borrow_mut()
        .state_mut()
        .add_property(3182, 1, &catalog)
        .unwrap();
    h.key(38);
    h.key(28);
    h.state.borrow_mut().state_mut().grant_menu(6, false);
    assert!(!h.bridge.use_item(0, 3182));
    h.state.borrow_mut().state_mut().grant_menu(6, true);
    h.state.borrow_mut().state_mut().set_player_locked(true);
    assert!(!h.bridge.use_item(0, 3182));
    h.state.borrow_mut().state_mut().set_player_locked(false);
    h.bridge.inner::<Pal4MenuState>().set_available(false);
    assert!(!h.bridge.use_item(0, 3182));
    assert!(h.state.borrow().request_menu(1, true));
    assert!(
        !h.bridge.use_item(0, 3182),
        "forced script menus cannot navigate away"
    );
    h.bridge.inner::<Pal4MenuState>().set_available(true);
    assert!(!h.bridge.can_use(0, 3182));
    assert_eq!(h.bridge.item_quantity(3182), 1);
}

#[test]
fn adventure_food_rounds_scaled_recovery_as_native_float_before_consumption() {
    let h = Harness::new();
    let catalog = h.state.borrow().catalog();
    {
        let mut session = h.state.borrow_mut();
        session.state_mut().add_property(3013, 2, &catalog).unwrap();
        let player = session.state_mut().player_mut(0);
        player.max_hp = 200;
        player.hp = 1;
        player.mp = 0;
    }
    h.key(38);
    h.key(28);
    h.key(0);
    let player = h.state.borrow().state().player(0).unwrap().clone();
    assert_eq!((player.hp, player.mp), (91, 4));
    assert_eq!(h.bridge.item_quantity(3013), 1);
    h.state.borrow_mut().state_mut().player_mut(0).hp = 0;
    assert!(
        !h.bridge.use_item(0, 3013),
        "ordinary food cannot revive or heal a dead role"
    );
    assert_eq!(h.bridge.item_quantity(3013), 1);
    assert_eq!(h.state.borrow().state().player(0).unwrap().mp, 4);
}

#[test]
fn system_load_rejects_bad_slots_and_exit_choices_require_confirmation() {
    let saves = SystemSaves::new();
    let h = Harness::in_namespace(saves.namespace());
    assert!(h.bridge.open(6));
    h.key(-1);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 750., 300.);
    h.key(0);
    assert!(!h.bridge.system_busy());
    h.key(38);
    h.click(&ui, 750., 460.);
    assert!(!h.bridge.system_busy());
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 0., 0., false);
    assert!(recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::TextAt { s, x, y, r, g, b, .. }
            if s == "确定要返回" && *x == 262. && *y == 258. && *r == 1. && *g == 1. && *b == 1.
    )));
    assert!(recorder.calls.borrow().iter().any(|call| matches!(
        call,
        UiCall::TextAt { s, r, g, b, .. }
            if s == "标题界面" && *r == 1. && (*g - 187. / 255.).abs() < 0.0001 && *b == 0.
    )));
    h.click(&ui, 240. + 200., 240. + 90.);
    assert!(!h.bridge.system_busy(), "cross cancels return-to-title");
    h.click(&ui, 750., 460.);
    h.key(0);
    assert!(
        !h.bridge.system_busy(),
        "Space must not accept a destructive default"
    );
    h.click(&ui, 240. + 65., 240. + 90.);
    assert!(h.bridge.system_busy());
}

#[test]
fn system_audio_host_repeats_step_without_press_edges_and_respect_capture() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        assert!(h.bridge.open(6));
        h.key(-1);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert!(h.bridge.set_audio_volume(false, 0.5));
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 760. * scale, 385. * scale);
        let repeat = |key| {
            h.repeated.set(key);
            h.key(-1);
            h.repeated.set(-1);
        };
        repeat(42);
        repeat(40);
        assert_eq!(h.audio_save_attempts.get(), 0);
        repeat(39);
        assert_eq!(h.bridge.audio_volume(true), 0.4);
        assert_eq!(h.bridge.audio_volume(false), 0.5);
        assert_eq!(h.audio_save_attempts.get(), 1);
        repeat(41);
        assert_eq!(h.bridge.audio_volume(true), 0.4);
        assert_eq!(h.audio_save_attempts.get(), 1);
        h.key(38);
        repeat(41);
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.audio_save_attempts.get(), 2);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        for _ in 0..3 {
            h.key(-1);
        }
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.audio_save_attempts.get(), 2);
        h.frame(ui.clone(), ox + 415.5 * scale, 57. * scale, true);
        repeat(41);
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.audio_save_attempts.get(), 2);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        repeat(39);
        repeat(41);
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.audio_save_attempts.get(), 2);
        h.click(&ui, ox + 760. * scale, 385. * scale);
        repeat(42);
        repeat(39);
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.bridge.audio_volume(false), 0.4);
        assert_eq!(h.audio_save_attempts.get(), 3);
        repeat(38);
        assert_eq!(h.bridge.active_tab(), 6);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_persistence_requires_commit_not_idle_focus_or_cancelled_drags() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        assert!(h.bridge.open(6));
        h.key(-1);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert!(h.bridge.set_audio_volume(false, 0.5));
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        assert_eq!(h.audio_save_attempts.get(), 0);
        h.click(&ui, ox + 760. * scale, 385. * scale);
        for _ in 0..3 {
            h.frame(ui.clone(), 0., 0., false);
        }
        assert_eq!(
            h.audio_save_attempts.get(),
            0,
            "entering and painting Settings must not call the persistence backend"
        );
        h.key(42);
        h.key(40);
        h.frame(ui.clone(), ox + 415.5 * scale, 57. * scale, false);
        h.frame(ui.clone(), 0., 0., false);
        assert_eq!(h.audio_save_attempts.get(), 0);
        h.key(41);
        assert_eq!(h.audio_save_attempts.get(), 1);
        for _ in 0..3 {
            h.frame(ui.clone(), 0., 0., false);
        }
        assert_eq!(
            h.audio_save_attempts.get(),
            1,
            "idle/error-modal frames must not repeat a failed persistence attempt"
        );
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        assert!(h.bridge.set_audio_volume(true, 1.));
        h.key(41);
        assert_eq!(h.audio_save_attempts.get(), 1);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        h.frame(ui.clone(), ox + 415.5 * scale, 57. * scale, true);
        h.frame(ui.clone(), ox + 500. * scale, 57. * scale, true);
        assert!(h.bridge.audio_volume(true) > 0.5);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.audio_save_attempts.get(), 1);
        h.click(&ui, ox + 300. * scale, 57. * scale);
        assert_eq!(h.audio_save_attempts.get(), 2);
        h.frame(ui.clone(), 0., 0., false);
        assert_eq!(h.audio_save_attempts.get(), 2);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        h.click(&ui, ox + 760. * scale, 385. * scale);
        h.frame(ui.clone(), 0., 0., false);
        assert_eq!(h.audio_save_attempts.get(), 2);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_pointer_leave_and_stationary_frames_keep_logical_focus_separate() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        h.host
            .call_void("record_system_thumbs", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 760. * scale, 380. * scale);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert!(h.bridge.set_audio_volume(false, 0.5));
        let paint = |x, y, down, expected| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), ox + x * scale, y * scale, down);
            let textures: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect { texture_com_id, .. }
                        if [9300, 9301].contains(texture_com_id) =>
                    {
                        Some(*texture_com_id)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(textures, expected);
        };
        paint(660., 200., false, vec![9301, 9300]);
        paint(415.5, 57., false, vec![9301, 9300]);
        paint(660., 200., false, vec![9300, 9300]);
        h.key(40);
        paint(660., 200., false, vec![9300, 9300]);
        assert!(h.bridge.set_audio_volume(true, 0.));
        h.key(39);
        paint(660., 200., false, vec![9300, 9300]);
        h.key(41);
        assert!((h.bridge.audio_volume(true) - 0.1).abs() < 0.000002);
        assert_eq!(h.bridge.audio_volume(false), 0.5);
        h.key(38);
        paint(660., 200., false, vec![9300, 9300]);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        h.key(42);
        paint(416.5, 95., false, vec![9300, 9301]);
        h.key(40);
        paint(416.5, 95., false, vec![9301, 9300]);
        paint(416.5, 95., false, vec![9301, 9300]);
        paint(418.5, 95., false, vec![9301, 9301]);
        paint(660., 200., false, vec![9301, 9300]);
        paint(415.5, 57., false, vec![9301, 9300]);
        h.key(42);
        paint(415.5, 57., false, vec![9300, 9301]);
        paint(417.5, 57., false, vec![9301, 9301]);
        paint(660., 200., false, vec![9300, 9301]);
        paint(415.5, 57., true, vec![9301, 9301]);
        paint(660., 200., true, vec![9301, 9301]);
        h.key(38);
        paint(660., 200., false, vec![9300, 9301]);
        assert_eq!(h.bridge.audio_volume(true), 0.5);
        assert_eq!(h.bridge.audio_volume(false), 0.5);
        assert_eq!(h.bridge.active_tab(), 6);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_settings_entry_and_reentry_activate_music_focus_without_changing_gains() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        h.host
            .call_void("record_system_thumbs", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert!(h.bridge.set_audio_volume(false, 0.75));
        let focus = |expected| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let textures: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect { texture_com_id, .. }
                        if [9300, 9301].contains(texture_com_id) =>
                    {
                        Some(*texture_com_id)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(textures, expected);
        };
        for return_y in [300., 245.] {
            h.click(&ui, ox + 760. * scale, 380. * scale);
            focus(vec![9301, 9300]);
            assert_eq!(h.bridge.audio_volume(true), 0.5);
            assert_eq!(h.bridge.audio_volume(false), 0.75);
            h.key(42);
            focus(vec![9300, 9301]);
            h.click(&ui, ox + 760. * scale, return_y * scale);
            h.click(&ui, ox + 760. * scale, 380. * scale);
            focus(vec![9301, 9300]);
            h.key(39);
            assert!((h.bridge.audio_volume(true) - 0.4).abs() < 0.000002);
            assert_eq!(h.bridge.audio_volume(false), 0.75);
            h.key(38);
            assert_eq!(h.bridge.active_tab(), 6);
            assert!(h.bridge.set_audio_volume(true, 0.5));
        }
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_arrow_keys_focus_visible_sliders_and_step_ten_percent_without_bypassing_capture() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        h.host
            .call_void("record_system_thumbs", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 760. * scale, 380. * scale);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert!(h.bridge.set_audio_volume(false, 0.75));
        let gains = |music: f32, sound: f32| {
            assert!((h.bridge.audio_volume(true) - music).abs() < 0.000002);
            assert!((h.bridge.audio_volume(false) - sound).abs() < 0.000002);
        };
        let focus = |expected| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let textures: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect { texture_com_id, .. }
                        if [9300, 9301].contains(texture_com_id) =>
                    {
                        Some(*texture_com_id)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(textures, expected);
        };
        h.key(40);
        h.key(40);
        gains(0.5, 0.75);
        focus(vec![9301, 9300]);
        h.key(39);
        gains(0.4, 0.75);
        focus(vec![9300, 9300]);
        h.key(42);
        h.key(41);
        gains(0.4, 0.75);
        h.key(38);
        assert_eq!(h.bridge.active_tab(), 6);
        h.key(41);
        gains(0.5, 0.75);
        h.key(38);
        h.key(42);
        focus(vec![9300, 9301]);
        h.key(39);
        gains(0.5, 0.65);
        h.key(38);
        h.key(40);
        h.key(41);
        gains(0.6, 0.65);
        h.key(38);
        assert!(h.bridge.set_audio_volume(true, 0.));
        h.key(39);
        h.key(41);
        gains(0.1, 0.65);
        h.key(38);
        assert!(h.bridge.set_audio_volume(true, 1.));
        h.key(41);
        h.key(39);
        gains(0.9, 0.65);
        h.key(38);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        h.frame(ui.clone(), ox + 415.5 * scale, 57. * scale, true);
        h.key(42);
        h.key(41);
        gains(0.5, 0.65);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        focus(vec![9300, 9300]);
        h.click(&ui, ox + 760. * scale, 300. * scale);
        h.key(41);
        h.key(42);
        gains(0.5, 0.65);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_thumb_grabs_preserve_offsets_and_apply_release_positions() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 760. * scale, 380. * scale);
        assert!(h.bridge.set_audio_volume(false, 0.6));
        let check_gain = |expected: f32| {
            assert!((h.bridge.audio_volume(true) - expected).abs() < 0.000002);
            assert_eq!(h.bridge.audio_volume(false), 0.6);
        };
        for grab in [1., 12.5, 24.] {
            assert!(h.bridge.set_audio_volume(true, 0.5));
            let x = 403. + grab;
            h.frame(ui.clone(), ox + x * scale, 57. * scale, true);
            check_gain(0.5);
            h.frame(ui.clone(), ox + (x + 29.8) * scale, 57. * scale, true);
            check_gain(0.6);
            h.frame(ui.clone(), ox + (x + 59.6) * scale, 57. * scale, false);
            check_gain(0.7);
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
        }
        assert!(h.bridge.set_audio_volume(true, 0.5));
        h.frame(ui.clone(), ox + 415.5 * scale, 57. * scale, true);
        h.frame(ui.clone(), ox + 700. * scale, 150. * scale, true);
        check_gain(1.);
        h.frame(ui.clone(), ox + 100. * scale, 150. * scale, true);
        check_gain(0.);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        check_gain(0.5);
        assert_eq!(
            h.bridge.active_tab(),
            6,
            "Escape cancels capture, not the menu"
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_track_steps_once_and_wheel_uses_signed_fractional_steps() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        h.host
            .call_void("record_system_thumbs", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 760. * scale, 380. * scale);
        assert!(h.bridge.set_audio_volume(true, 0.5));
        assert!(h.bridge.set_audio_volume(false, 0.75));
        h.key(42);
        let check_gain = |expected: f32| {
            assert!((h.bridge.audio_volume(true) - expected).abs() < 0.000002);
            assert_eq!(h.bridge.audio_volume(false), 0.75);
        };
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), ox + 260. * scale, 57. * scale, true);
        check_gain(0.49);
        for _ in 0..3 {
            h.frame(ui.clone(), ox + 570. * scale, 57. * scale, true);
            check_gain(0.49);
        }
        assert!(
            !recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.contains("保存失败"))),
            "a held track gesture must not attempt persistence before release"
        );
        assert!(
            !recorder.calls.borrow().iter().any(|call| matches!(
                call,
                UiCall::ImageRect {
                    texture_com_id: 9301, y0,
                    ..
                } if *y0 == (38. * scale) as f32
            )),
            "holding the music track does not push its unfocused thumb or start a drag"
        );
        h.frame(ui.clone(), ox + 570. * scale, 57. * scale, false);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 570. * scale, 57. * scale);
        check_gain(0.5);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        for (delta, expected) in [(2.5, 0.525), (-0.5, 0.52), (-1000., 0.), (1000., 1.)] {
            recorder.set_mouse_wheel(delta);
            h.frame(ui.clone(), ox + 300. * scale, 57. * scale, false);
            check_gain(expected);
            h.frame(ui.clone(), ox + 300. * scale, 57. * scale, false);
            check_gain(expected);
            recorder.set_mouse_wheel(0.);
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
        }
        recorder.set_mouse_wheel(-2.);
        h.frame(ui.clone(), ox + 650. * scale, 200. * scale, false);
        check_gain(1.);
        h.frame(ui.clone(), ox + 300. * scale, 95. * scale, false);
        assert!((h.bridge.audio_volume(false) - 0.73).abs() < 0.000002);
        assert_eq!(h.bridge.audio_volume(true), 1.);
        recorder.set_mouse_wheel(0.);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_thumbs_use_native_size_travel_hover_and_captured_art_without_an_extra_track() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let h = Harness::in_namespace(saves.namespace());
        h.host
            .call_void("record_system_thumbs", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert!(h.bridge.open(6));
        h.key(-1);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 760. * scale, 380. * scale);
        let thumbs = || {
            recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id,
                        x0,
                        y0,
                        x1,
                        y1,
                        ..
                    } if [9300, 9301].contains(texture_com_id) => {
                        Some((*texture_com_id, [*x0, *y0, *x1, *y1]))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for gain in [0., 0.5, 1.] {
            assert!(h.bridge.set_audio_volume(true, gain));
            assert!(h.bridge.set_audio_volume(false, 1. - gain));
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let expected: Vec<_> = [(254., 38., gain), (255., 76., 1. - gain)]
                .into_iter()
                .enumerate()
                .map(|(index, (x, y, value))| {
                    let left = x + value as f64 * 298.;
                    (
                        if index == 0 { 9301 } else { 9300 },
                        [
                            (ox + left * scale) as f32,
                            (y * scale) as f32,
                            (ox + (left + 25.) * scale) as f32,
                            ((y + 38.) * scale) as f32,
                        ],
                    )
                })
                .collect();
            assert_eq!(thumbs(), expected);
            assert!(
                !recorder.calls.borrow().iter().any(|call| matches!(
                    call,
                    UiCall::TextAt { y, .. } if *y < (259. * scale) as f32
                )),
                "idle Settings audio and toggle sections use authored image labels, without duplicate titles, endpoint captions or helper text"
            );
            assert!(
                !recorder.calls.borrow().iter().any(|call| matches!(
                    call, UiCall::FillRect { x0, y0, x1, y1, .. }
                    if *x0 >= (ox+254.*scale) as f32 && *x1 <= (ox+578.*scale) as f32
                        && *y0 >= (38.*scale) as f32 && *y1 <= (114.*scale) as f32
                )),
                "the authored transparent container must not acquire an opaque track"
            );
        }
        h.key(42);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), ox + 564. * scale, 57. * scale, false);
        assert_eq!(thumbs()[0].0, 9301, "the thumb itself highlights on hover");
        assert_eq!(thumbs()[1].0, 9301);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), ox + 260. * scale, 57. * scale, false);
        assert_eq!(thumbs()[0].0, 9300);
        assert_eq!(thumbs()[1].0, 9301);
        h.frame(ui.clone(), ox + 564. * scale, 57. * scale, true);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), ox + 100. * scale, 200. * scale, true);
        assert_eq!(
            thumbs()[0].0,
            9301,
            "captured dragging retains pushed artwork outside the widget"
        );
        assert_eq!(thumbs()[1].0, 9301);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        assert_eq!(
            h.bridge.audio_volume(true),
            1.,
            "Escape still restores the original gain"
        );
        h.frame(ui.clone(), ox + 400. * scale, 57. * scale, true);
        h.frame(ui.clone(), ox + 400. * scale, 57. * scale, false);
        recorder.calls.borrow_mut().clear();
        let x = 254. + h.bridge.audio_volume(true) as f64 * 298. + 12.;
        h.frame(ui.clone(), ox + x * scale, 57. * scale, false);
        assert!(
            thumbs().iter().all(|(texture, _)| *texture == 9300),
            "a persistence-error modal blocks underlying hover artwork"
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn system_audio_sliders_clamp_independently_and_surface_persistence_failure() {
    let saves = SystemSaves::new();
    let h = Harness::in_namespace(saves.namespace());
    assert!(h.bridge.open(6));
    h.key(-1);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 760., 380.);
    h.frame(ui.clone(), 564., 52., true);
    h.frame(ui.clone(), 200., 52., true);
    h.frame(ui.clone(), 200., 52., false);
    assert_eq!(h.bridge.audio_volume(true), 0.);
    assert_eq!(h.bridge.audio_volume(false), 1.);
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|c| matches!(c, UiCall::TextAt { s,.. } if s.contains("保存失败")))
    );
    assert!(!h.bridge.set_audio_volume(false, f32::NAN));
    h.key(38);
    assert_eq!(h.bridge.active_tab(), 6);
    h.frame(ui.clone(), 565., 95., true);
    h.frame(ui.clone(), 60., 560., true);
    assert_eq!(
        h.bridge.active_tab(),
        6,
        "slider capture blocks toolbar changes"
    );
    h.key(38);
    assert_eq!(
        h.bridge.active_tab(),
        6,
        "Escape ends a captured drag before closing"
    );
    assert_eq!(
        h.bridge.audio_volume(false),
        1.,
        "cancelling restores the captured gain"
    );
    h.frame(ui.clone(), 0., 0., false);
    h.key(38);
    assert_eq!(h.bridge.active_tab(), -1);
    assert!(!h.bridge.set_audio_volume(false, 0.));
}

#[test]
fn native_menu_displays_saved_and_current_session_time_separately() {
    let h = Harness::new();
    h.state.borrow_mut().advance_play_time(3661.0);
    let saved = h.state.borrow().state().clone();
    h.state.borrow_mut().advance_play_time(60.0);
    h.state.borrow_mut().replace_state(saved);
    h.key(38);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui, 0.0, 0.0, false);
    let calls = recorder.calls.borrow();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "01:01:01"))
    );
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "01:02:01"))
    );
}

#[test]
fn menu_new_category_is_real_history_and_rage_is_authoritative() {
    let h = Harness::new();
    assert_eq!(h.bridge.inventory_item(1, -1, 0), 3000);
    let catalog = h.state.borrow().catalog();
    h.state
        .borrow_mut()
        .state_mut()
        .add_property(3100, 1, &catalog)
        .unwrap();
    assert_eq!(h.bridge.inventory_item(1, -1, 0), 3100);
    assert_eq!(h.bridge.inventory_item(1, 0, 0), 3000);
    h.state.borrow_mut().state_mut().player_mut(0).rage = 37;
    h.key(38);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui, 0., 0., false);
    assert!(
        recorder
            .calls
            .borrow()
            .iter()
            .any(|c| matches!(c,UiCall::TextAt { s,.. } if s=="37/100"))
    );
}

#[test]
fn item_popup_keeps_native_event_origin_without_screen_or_toolbar_constraints() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        let expected = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.key(38);
        for (tab, item, use_label) in [(1, 3000, "使用"), (2, 3502, "装备")] {
            h.key(27 + tab);
            h.frame(ui.clone(), 0., 0., false);
            // Off-list origins exercise the shared builder, not reachable inventory clicks.
            for (x, y) in [(400., 100.), (650., 520.), (760., 590.), (-10., -8.)] {
                h.host
                    .call_void(
                        "open_actions",
                        vec![
                            h.menu.clone(),
                            Data::Int(tab as i64),
                            Data::Int(item),
                            Data::Float(x),
                            Data::Float(y),
                        ],
                    )
                    .unwrap();
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 300. * scale, false);
                for (label, offset) in [(use_label, 12.), ("丢弃", 40.)] {
                    assert!(
                        recorder.calls.borrow().iter().any(|call| matches!(
                            call, UiCall::TextAt { s, x: tx, y: ty, .. }
                                if s == label && *ty == ((y + offset) * scale) as f32
                                    && *tx >= (ox + (x + 6.) * scale) as f32
                                    && *tx < (ox + (x + 69.) * scale) as f32
                        )),
                        "tab {tab} popup at ({x}, {y}) must keep its supplied origin"
                    );
                }
                if x == 650. {
                    h.click(&ui, ox + 680. * scale, 567. * scale);
                    assert_eq!(
                        h.action_mode(),
                        2,
                        "original-position Discard receives the click"
                    );
                    assert_eq!(
                        h.bridge.active_tab(),
                        tab,
                        "popup must capture clicks overlapping the System toolbar"
                    );
                    h.key(38);
                    assert_eq!(h.action_mode(), 0);
                }
                h.key(38);
                assert_eq!(h.action_mode(), -1);
                h.frame(ui.clone(), 0., 0., false);
            }
        }
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            expected,
            "popup painting, browsing and cancelled confirmation must not spend inventory"
        );
    }
}

#[test]
fn property_enter_opens_hovered_actions_at_native_position_and_navigates_without_spending() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for id in 3020..3034 {
            let mut item = definitions.properties[&3000].clone();
            item.id = id;
            definitions.properties.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom.clone());
        for id in 3020..3034 {
            h.state
                .borrow_mut()
                .state_mut()
                .add_property(id, 2, &custom)
                .unwrap();
        }
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3100, 2, &custom)
            .unwrap();
        h.key(38);
        h.key(28);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
        h.frame(ui.clone(), 0., 0., false);
        click(750., 245.);
        h.key(41);
        recorder.set_mouse_wheel(-0.5);
        h.frame(ui.clone(), ox + 410. * scale, 150. * scale, false);
        recorder.set_mouse_wheel(0.);
        h.frame(ui.clone(), ox + 410. * scale, 150. * scale, true);
        h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
        let item = h.bridge.inventory_item(1, 0, 4);
        assert!(item > 0 && item != 3000);
        let mut expected = h.state.borrow().state().clone();
        h.key(51);
        assert_eq!(h.action_mode(), 0);
        assert!(matches!(
            h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
            Data::Float(value) if (value-34.15).abs()<0.001
        ));
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
        assert!(recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, x, y, .. }
                if s == "使用" && *y == (112. * scale) as f32
                    && *x >= (ox + 406. * scale) as f32
                    && *x < (ox + 469. * scale) as f32
        )));
        h.frame(ui.clone(), ox + 430. * scale, 145. * scale, false);
        h.key(40);
        h.frame(ui.clone(), ox + 430. * scale, 145. * scale, false);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            1,
            "stationary pointer must not override keyboard Use focus"
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        click(246., 150.);
        assert!(expected.use_property(0, item, &custom));
        expected.record_property_use(0, item);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.key(51);
        h.key(42);
        h.key(51);
        assert_eq!(h.action_mode(), 2);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            2,
            "Enter must not default-confirm destructive dialogs"
        );
        h.key(38);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        click(750., 420.);
        h.key(51);
        h.key(40);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            2,
            "navigation must skip disabled material Use"
        );
        h.key(38);
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        click(750., 476.);
        assert_eq!(h.bridge.inventory_count(1, 4), 0);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            -1,
            "empty categories must not open phantom actions"
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
    }
}

#[test]
fn selector_keyboard_wraps_present_roles_and_rebuilds_focus_after_each_use() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for roles in [&[1, 3][..], &[0, 2, 3]] {
            for target in [1, 3] {
                let mut custom = catalog();
                let definitions = Rc::get_mut(&mut custom).unwrap();
                definitions.properties.get_mut(&3000).unwrap().target = target;
                definitions.skills.get_mut(&7200).unwrap().parameters[4] = 10.;
                let h = Harness::with_catalog("OpenPAL4", custom.clone());
                {
                    let mut session = h.state.borrow_mut();
                    session.state_mut().add_property(3000, 2, &custom).unwrap();
                    for role in 0..4 {
                        session.state_mut().set_in_team(role, roles.contains(&role));
                        session.state_mut().player_mut(role).hp =
                            if roles.len() == 3 && role == 2 { 0 } else { 10 };
                    }
                }
                h.key(38);
                h.key(28);
                let (recorder, ui) = RecordingUiHost::create();
                recorder.set_display_size(width, height);
                let id = h.host.intern(ui);
                let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
                h.host.root(ui.clone());
                h.frame(ui.clone(), 0., 0., false);
                h.click(&ui, ox + 750. * scale, 245. * scale);
                h.key(51);
                h.key(51);
                assert_eq!(h.action_mode(), 1);
                h.frame(ui.clone(), 0., 0., false);
                let mut expected = h.state.borrow().state().clone();
                let snapshot = || serde_json::to_value(h.state.borrow().state()).unwrap();
                if roles.len() == 3 {
                    h.key(41);
                    h.key(51);
                    assert_eq!(
                        h.action_mode(),
                        1,
                        "dead present roles are focusable but cannot confirm"
                    );
                    assert_eq!(snapshot(), serde_json::to_value(&expected).unwrap());
                    h.key(41);
                    h.key(41);
                }
                let first = roles[0];
                let last = *roles.last().unwrap();
                h.key(51);
                assert!(expected.use_property(first, 3000, &custom));
                expected.record_property_use(0, 3000);
                assert_eq!(snapshot(), serde_json::to_value(&expected).unwrap());
                h.key(39);
                h.key(41);
                assert_eq!(snapshot(), serde_json::to_value(&expected).unwrap());
                h.frame(ui.clone(), 0., 0., false);
                let first_slot = if roles.len() < 3 { 1 } else { 0 };
                let last_x = 19. + (first_slot + roles.len() - 1) as f64 * 166. + 80.;
                h.frame(ui.clone(), ox + last_x * scale, 150. * scale, false);
                h.key(41);
                h.frame(ui.clone(), ox + last_x * scale, 150. * scale, false);
                h.key(51);
                assert!(expected.use_property(first, 3000, &custom));
                expected.record_property_use(0, 3000);
                assert_eq!(
                    snapshot(),
                    serde_json::to_value(&expected).unwrap(),
                    "stationary pointer must not override wrapped keyboard focus"
                );
                h.key(39);
                h.key(51);
                assert!(expected.use_property(last, 3000, &custom));
                expected.record_property_use(0, 3000);
                assert_eq!(snapshot(), serde_json::to_value(&expected).unwrap());
                h.key(51);
                assert!(expected.use_property(first, 3000, &custom));
                expected.record_property_use(0, 3000);
                assert_eq!(
                    snapshot(),
                    serde_json::to_value(&expected).unwrap(),
                    "repeat Enter must return to the first present role after use"
                );
                assert_eq!(h.action_mode(), -1);
                assert_eq!(
                    h.bridge.active_tab(),
                    1,
                    "exhaustion must not click through"
                );
                assert_eq!(h.bridge.item_quantity(3000), 0);
            }
        }
    }
}

#[test]
fn selector_keyboard_rechecks_permissions_and_does_not_spend_on_no_effect() {
    let h = Harness::new();
    h.key(38);
    h.key(28);
    h.key(51);
    h.key(51);
    assert_eq!(h.action_mode(), 1);
    h.state.borrow_mut().state_mut().grant_menu(1, false);
    let before = serde_json::to_value(h.state.borrow().state()).unwrap();
    h.key(51);
    assert_eq!(h.action_mode(), 1);
    assert_eq!(
        serde_json::to_value(h.state.borrow().state()).unwrap(),
        before
    );
    h.state.borrow_mut().state_mut().grant_menu(1, true);
    h.state.borrow_mut().state_mut().player_mut(0).hp = 210;
    let before = serde_json::to_value(h.state.borrow().state()).unwrap();
    h.key(51);
    assert_eq!(h.action_mode(), 3);
    assert_eq!(
        serde_json::to_value(h.state.borrow().state()).unwrap(),
        before
    );
}

#[test]
fn equipped_slot_keys_follow_native_navigation_and_distinct_enter_indices() {
    for (width, height) in [(800, 600), (1600, 900), (1600, 1200)] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for id in [3901, 3902] {
            let mut item = definitions.equipment[&3558].clone();
            item.id = id;
            item.kind = EquipmentType::Accessory;
            definitions.equipment.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom.clone());
        for id in [3558, 3586, 3612, 3901, 3902] {
            h.state
                .borrow_mut()
                .state_mut()
                .add_player_equip(0, id, &custom)
                .unwrap();
        }
        let mut expected = h.state.borrow().state().clone();
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        let focus = || {
            ["slot_focus", "slot_highlight"].map(|name| {
                match h
                    .host
                    .call_returning_data(name, vec![h.menu.clone()])
                    .unwrap()
                {
                    Data::Int(value) => value,
                    _ => panic!("expected equipment focus integer"),
                }
            })
        };
        let assert_state =
            |expected: &shared::openpal4::states::persistent_state::Pal4PersistentState| {
                assert_eq!(
                    serde_json::to_value(h.state.borrow().state()).unwrap(),
                    serde_json::to_value(expected).unwrap()
                );
            };
        h.key(52);
        assert_eq!(
            focus(),
            [1, 1],
            "activation chooses first enabled raw control"
        );
        h.key(40);
        assert_eq!(focus(), [5, 5], "Up wraps and skips the weapon");
        h.key(42);
        assert_eq!(focus(), [1, 1]);
        h.key(41);
        assert_eq!(
            focus(),
            [4, 2],
            "Right follows the reordered navigation vector"
        );
        h.key(51);
        expected.unequip_to_inventory(0, 4, &custom).unwrap();
        assert_state(&expected);
        assert_eq!(
            h.bridge.equipped_item(0, 3),
            3612,
            "native Enter uses raw control 4, not highlighted feet"
        );
        assert_eq!(focus(), [1, 1], "Enter restarts first-enabled focus");
        h.key(42);
        assert_eq!(focus(), [3, 3], "Down skips the now-empty first accessory");
        h.key(41);
        h.key(39);
        assert_eq!(
            focus(),
            [3, 3],
            "no horizontal wrap or fallback past a disabled partner"
        );
        h.key(51);
        expected.unequip_to_inventory(0, 1, &custom).unwrap();
        assert_state(&expected);
        h.key(41);
        assert_eq!(focus(), [4, 2]);
        h.key(51);
        assert_state(&expected);
        assert_eq!(
            focus(),
            [1, 1],
            "empty raw target is inert but restarts focus"
        );
        h.state.borrow_mut().state_mut().grant_menu(2, false);
        let rejected = h.state.borrow().state().clone();
        h.key(51);
        assert_state(&rejected);
        h.state.borrow_mut().state_mut().grant_menu(2, true);
        h.key(40);
        assert_eq!(focus(), [5, 5]);
        h.key(51);
        expected.unequip_to_inventory(0, 5, &custom).unwrap();
        assert_state(&expected);
        h.key(51);
        expected.unequip_to_inventory(0, 2, &custom).unwrap();
        assert_state(&expected);
        assert_eq!(focus(), [2, 2], "activation uses raw feet index");
        h.key(42);
        assert_eq!(
            focus(),
            [4, 2],
            "single enabled row wraps in navigation order"
        );
        h.key(51);
        assert_state(&expected);
        assert_eq!(focus(), [2, 2]);
        h.key(51);
        expected.unequip_to_inventory(0, 3, &custom).unwrap();
        assert_state(&expected);
        assert_eq!(focus(), [-1, -1], "last removal returns to list mode");
        assert_eq!(h.action_mode(), -1);
        h.key(52);
        assert_eq!(focus(), [-1, -1], "weapon-only Tab does not capture keys");
        h.key(40);
        h.key(52);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            -1,
            "weapon-only Tab preserves underlying header focus"
        );
        h.key(42);
        h.key(51);
        assert_eq!(h.action_mode(), 0);
        h.key(52);
        assert_eq!(h.action_mode(), 0, "popup captures Tab");
        assert_eq!(focus(), [-1, -1]);
        assert_state(&expected);
    }
}

#[test]
fn equipped_slot_pointer_handoff_preserves_list_browsing_and_header_return() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for id in 3503..3512 {
            let mut item = definitions.equipment[&3502].clone();
            item.id = id;
            definitions.equipment.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom.clone());
        {
            let mut session = h.state.borrow_mut();
            for id in [3558, 3586, 3612] {
                session
                    .state_mut()
                    .add_player_equip(0, id, &custom)
                    .unwrap();
            }
            for id in 3503..3512 {
                session.state_mut().add_equipment(id, 1);
            }
            session.state_mut().set_in_team(3, true);
        }
        let mut expected = h.state.borrow().state().clone();
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let frame = |x, y, down| h.frame(ui.clone(), ox + x * scale, y * scale, down);
        let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
        let value = |name| {
            h.host
                .call_returning_data(name, vec![h.menu.clone()])
                .unwrap()
        };
        frame(200., 300., false);
        click(750., 245.);
        for _ in 0..5 {
            h.key(42);
        }
        recorder.set_mouse_wheel(-0.5);
        frame(410., 90., false);
        recorder.set_mouse_wheel(0.);
        frame(410., 90., true);
        frame(200., 300., false);
        let scroll = value("scroll");
        let preview = value("preview_item");
        h.key(52);
        assert_eq!(value("slot_focus"), Data::Int(1));
        frame(560., 413., false);
        frame(200., 300., false);
        assert_eq!(value("slot_highlight"), Data::Int(-1));
        assert_eq!(
            value("slot_focus"),
            Data::Int(1),
            "pointer move clears art, not keyboard index"
        );
        assert_eq!(value("preview_item"), preview);
        assert_eq!(value("scroll"), scroll);
        h.key(51);
        expected.unequip_to_inventory(0, 2, &custom).unwrap();
        assert_eq!(h.bridge.equipped_item(0, 1), 3558);
        assert_eq!(value("slot_focus"), Data::Int(2));
        frame(200., 300., false);
        assert_eq!(
            value("scroll"),
            scroll,
            "keyboard Unequip retains fractional browsing"
        );
        frame(200., 300., true);
        frame(560., 413., false);
        assert_eq!(
            value("slot_focus"),
            Data::Int(3),
            "mouseup retargets even without a completed slot click"
        );
        assert_eq!(h.bridge.equipped_item(0, 1), 3558);
        h.key(51);
        expected.unequip_to_inventory(0, 1, &custom).unwrap();
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        h.key(52);
        assert_eq!(value("slot_focus"), Data::Int(-1));
        h.key(51);
        assert_eq!(
            h.action_mode(),
            0,
            "Tab returns without changing list hover"
        );
        h.key(38);
        frame(200., 300., false);
        click(750., 245.);
        h.key(40);
        h.key(52);
        h.key(52);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            -1,
            "Tab round-trip retains underlying header mode"
        );
        h.key(42);
        h.key(51);
        assert_eq!(h.action_mode(), 0);
        h.key(38);
        frame(200., 300., false);
        h.key(52);
        click(750., 476.);
        assert_eq!(
            value("slot_focus"),
            Data::Int(-1),
            "category click restores list mode"
        );
        h.key(52);
        h.key(5);
        assert_eq!(
            value("slot_focus"),
            Data::Int(-1),
            "actor rebuild restores list mode"
        );
        h.key(17);
        click(750., 245.);
        h.key(52);
        h.key(28);
        h.key(29);
        assert_eq!(
            value("slot_focus"),
            Data::Int(-1),
            "tab rebuild restores list mode"
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
    }
}

#[test]
fn equipment_header_directional_focus_preserves_pointer_browsing_and_blocks_list_actions() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for id in 3503..3512 {
            let mut item = definitions.equipment[&3502].clone();
            item.id = id;
            item.description = format!("Detail {id}");
            definitions.equipment.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom);
        {
            let mut session = h.state.borrow_mut();
            for role in 0..4 {
                session
                    .state_mut()
                    .set_in_team(role, role == 0 || role == 3);
            }
            for id in 3503..3512 {
                session.state_mut().add_equipment(id, 1);
            }
        }
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
        let value = |name| match h
            .host
            .call_returning_data(name, vec![h.menu.clone()])
            .unwrap()
        {
            Data::Int(value) => value,
            _ => panic!("expected integer from {name}"),
        };
        h.frame(ui.clone(), 0., 0., false);
        click(750., 245.);
        h.key(41);
        h.key(39);
        assert_eq!(value("tick"), 0, "list Left/Right must not page");
        assert_eq!(value("role"), 0);
        h.key(42);
        h.key(41);
        assert_eq!(value("tick"), 1);
        h.key(40);
        h.key(40);
        h.key(51);
        assert_eq!(h.action_mode(), -1, "header Enter must be inert");
        // Moving through the list updates details without leaving header focus.
        h.frame(ui.clone(), ox + 410. * scale, 75. * scale, false);
        h.key(51);
        assert_eq!(h.action_mode(), -1);
        h.key(41);
        assert_eq!(value("role"), 3, "header Right skips absent members");
        h.key(41);
        assert_eq!(value("role"), 0, "header navigation wraps");
        h.key(39);
        assert_eq!(value("role"), 3);
        h.key(51);
        assert_eq!(h.action_mode(), -1, "actor rebuild must retain key focus");
        h.key(42);
        h.key(51);
        assert_eq!(h.action_mode(), 0);
        assert_eq!(
            value("action_item"),
            h.bridge.inventory_item(2, 0, 0) as i64
        );
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.key(40);
        recorder.set_mouse_wheel(-2.5);
        h.frame(ui.clone(), ox + 410. * scale, 90. * scale, false);
        recorder.set_mouse_wheel(0.);
        let scroll = h
            .host
            .call_returning_data("scroll", vec![h.menu.clone()])
            .unwrap();
        assert!(matches!(scroll, Data::Float(value) if (value-27.25).abs()<0.001));
        h.key(42);
        assert_eq!(value("tick"), 0);
        assert_eq!(
            h.host
                .call_returning_data("scroll", vec![h.menu.clone()])
                .unwrap(),
            scroll,
            "native header Down sets hover zero without scrolling"
        );
        h.key(51);
        assert_eq!(
            value("action_item"),
            h.bridge.inventory_item(2, 0, 0) as i64
        );
        h.key(41);
        assert_eq!(value("role"), 3, "popup must capture header keys");
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.key(40);
        click(750., 245.);
        h.key(51);
        assert_eq!(h.action_mode(), 0, "category click restores list mode");
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.key(40);
        click(390., 15.);
        assert_eq!(value("role"), 0);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            0,
            "pointer actor switch restores list mode"
        );
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        h.key(40);
        h.key(5);
        assert_eq!(value("role"), 3);
        h.key(51);
        assert_eq!(
            h.action_mode(),
            0,
            "legacy actor shortcut restores list mode"
        );
        h.key(38);
        h.frame(ui.clone(), 0., 0., false);
        click(750., 476.);
        for key in [40, 41, 39, 42, 51] {
            h.key(key);
        }
        assert_eq!(value("role"), 3, "empty list cannot enter header mode");
        assert_eq!(h.action_mode(), -1);
        h.key(28);
        h.key(41);
        assert_eq!(value("tick"), 2, "property paging remains unchanged");
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before,
            "focus, details and popup browsing must never mutate persistent state"
        );
    }
}

#[test]
fn equipment_enter_preserves_hovered_actions_until_explicit_captured_role_confirmation() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for role in [0, 3] {
            for allowed in [true, false] {
                let mut custom = catalog();
                let definitions = Rc::get_mut(&mut custom).unwrap();
                for id in 3503..3519 {
                    let mut item = definitions.equipment[&3502].clone();
                    item.id = id;
                    item.name = format!("Sword {id}");
                    item.level_limits[role] = if allowed { 1 } else { 0 };
                    definitions.equipment.insert(id, item);
                }
                let h = Harness::with_catalog("OpenPAL4", custom.clone());
                {
                    let mut session = h.state.borrow_mut();
                    for member in 0..4 {
                        session
                            .state_mut()
                            .set_in_team(member, member == 0 || member == 3);
                    }
                    for id in 3503..3519 {
                        session.state_mut().add_equipment(id, 2);
                    }
                }
                h.host
                    .call_void("record_row_art", vec![h.menu.clone()])
                    .unwrap();
                h.key(38);
                h.key(29);
                if role == 3 {
                    h.key(5);
                }
                let (recorder, ui) = RecordingUiHost::create();
                recorder.set_display_size(width, height);
                let id = h.host.intern(ui);
                let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
                h.host.root(ui.clone());
                h.frame(ui.clone(), 0., 0., false);
                let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
                click(750., 245.);
                for _ in 0..5 {
                    h.key(42);
                }
                recorder.set_mouse_wheel(-0.5);
                h.frame(ui.clone(), ox + 410. * scale, 90. * scale, false);
                recorder.set_mouse_wheel(0.);
                h.frame(ui.clone(), ox + 410. * scale, 90. * scale, true);
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                let item = h.bridge.inventory_item(2, 0, 3);
                assert!(item >= 3503);
                let mut expected = h.state.borrow().state().clone();
                h.key(51);
                assert_eq!(h.action_mode(), 0);
                assert!(matches!(
                    h.host.call_returning_data("action_item", vec![h.menu.clone()]).unwrap(),
                    Data::Int(value) if value == item as i64
                ));
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                assert!(recorder.calls.borrow().iter().any(|call| matches!(
                    call, UiCall::TextAt { s, x, y, .. }
                        if s == "装备" && *y == (112. * scale) as f32
                            && *x >= (ox + 406. * scale) as f32
                            && *x < (ox + 469. * scale) as f32
                )));
                h.key(5);
                h.key(28);
                assert_eq!(h.bridge.active_tab(), 2);
                h.key(38);
                assert_eq!(h.action_mode(), -1);
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                for texture in [9001, 9002] {
                    let ys: Vec<_> = recorder
                        .calls
                        .borrow()
                        .iter()
                        .filter_map(|call| match call {
                            UiCall::ImageRect {
                                texture_com_id, y0, ..
                            } if *texture_com_id == texture => Some(*y0),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(ys, vec![((65. + 3. * 27. - 58.45) * scale) as f32]);
                }
                assert!(matches!(
                    h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                    Data::Float(value) if (value-58.45).abs()<0.001
                ));
                assert!(matches!(
                    h.host
                        .call_returning_data("tick", vec![h.menu.clone()])
                        .unwrap(),
                    Data::Int(5)
                ));
                assert_eq!(
                    serde_json::to_value(h.state.borrow().state()).unwrap(),
                    serde_json::to_value(&expected).unwrap()
                );
                h.key(51);
                if !allowed {
                    h.key(40);
                }
                h.key(51);
                if allowed {
                    expected.equip_from_inventory(role, item, &custom).unwrap();
                    assert_eq!(h.action_mode(), -1);
                } else {
                    assert_eq!(
                        h.action_mode(),
                        2,
                        "disabled Equip must focus Discard instead"
                    );
                    h.key(51);
                    assert_eq!(h.action_mode(), 2, "Enter must not confirm destruction");
                    h.key(38);
                    h.key(38);
                }
                h.frame(ui.clone(), 0., 0., false);
                click(750., 476.);
                assert_eq!(h.bridge.inventory_count(2, 4), 0);
                h.key(51);
                assert_eq!(h.action_mode(), -1);
                assert_eq!(
                    serde_json::to_value(h.state.borrow().state()).unwrap(),
                    serde_json::to_value(&expected).unwrap()
                );
            }
        }
    }
}

#[test]
fn equipment_equip_rebuilds_browsing_but_retains_equipped_details_until_hover_changes() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for stock in [1, 2] {
            let mut custom = catalog();
            let definitions = Rc::get_mut(&mut custom).unwrap();
            for id in 3503..3519 {
                let mut item = definitions.equipment[&3502].clone();
                item.id = id;
                item.name = format!("Sword {id}");
                definitions.equipment.insert(id, item);
            }
            for item in definitions.equipment.values_mut() {
                item.description = format!("Equipment detail {}", item.id);
            }
            let h = Harness::with_catalog("OpenPAL4", custom.clone());
            {
                let mut session = h.state.borrow_mut();
                session.state_mut().set_in_team(3, true);
                for id in 3503..3519 {
                    session.state_mut().add_equipment(id, stock);
                }
            }
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            h.key(38);
            h.key(29);
            let mut expected = h.state.borrow().state().clone();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
            let assert_browsing =
                |row: Option<i32>, marked: Option<i32>, offset: f64, detail: Option<i32>| {
                    recorder.calls.borrow_mut().clear();
                    h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                    let calls = recorder.calls.borrow();
                    for (texture, row) in [(9001, marked), (9002, row)] {
                        let ys: Vec<_> = calls
                            .iter()
                            .filter_map(|call| match call {
                                UiCall::ImageRect {
                                    texture_com_id, y0, ..
                                } if *texture_com_id == texture => Some(*y0),
                                _ => None,
                            })
                            .collect();
                        let expected: Vec<_> = row
                            .map(|row| ((65. + row as f64 * 27. - offset) * scale) as f32)
                            .into_iter()
                            .collect();
                        assert_eq!(ys, expected, "brush {texture} at {width}x{height}");
                    }
                    let details: Vec<_> = calls
                        .iter()
                        .filter_map(|call| match call {
                            UiCall::TextAt { s, .. } if s.starts_with("Equipment detail ") => {
                                Some(s.clone())
                            }
                            _ => None,
                        })
                        .collect();
                    let expected: Vec<_> = detail
                        .map(|item: i32| format!("Equipment detail {item}"))
                        .into_iter()
                        .collect();
                    assert_eq!(details, expected);
                    assert!(matches!(
                        h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                        Data::Float(value) if (value-offset).abs()<0.001
                    ));
                    let preview = row.map_or_else(
                        || h.bridge.equipped_item(0, 0),
                        |row| h.bridge.inventory_item(2, 0, row),
                    );
                    assert!(matches!(
                        h.host.call_returning_data("preview_item", vec![h.menu.clone()]).unwrap(),
                        Data::Int(value) if value == i64::from(preview)
                    ));
                };
            h.frame(ui.clone(), 0., 0., false);
            click(750., 245.);
            for _ in 0..5 {
                h.key(42);
            }
            recorder.set_mouse_wheel(-0.5);
            h.frame(ui.clone(), ox + 410. * scale, 90. * scale, false);
            recorder.set_mouse_wheel(0.);
            h.frame(ui.clone(), ox + 410. * scale, 90. * scale, true);
            h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
            let item = h.bridge.inventory_item(2, 0, 3);
            h.key(51);
            h.state.borrow_mut().state_mut().grant_menu(2, false);
            h.key(51);
            assert_eq!(h.action_mode(), 0);
            h.state.borrow_mut().state_mut().grant_menu(2, true);
            h.key(38);
            assert_browsing(Some(3), Some(3), 58.45, Some(item));
            assert!(matches!(
                h.host
                    .call_returning_data("tick", vec![h.menu.clone()])
                    .unwrap(),
                Data::Int(5)
            ));
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            h.key(51);
            h.key(51);
            expected.equip_from_inventory(0, item, &custom).unwrap();
            assert_eq!(h.action_mode(), -1);
            assert_eq!(h.bridge.item_quantity(item), stock - 1);
            assert_browsing(Some(0), None, 0., Some(item));
            assert_eq!(h.bridge.inventory_item(2, 0, 0), 3501);
            assert!(matches!(
                h.host
                    .call_returning_data("tick", vec![h.menu.clone()])
                    .unwrap(),
                Data::Int(0)
            ));
            h.frame(ui.clone(), ox + 410. * scale, 70. * scale, false);
            h.frame(ui.clone(), ox + 411. * scale, 70. * scale, false);
            assert_browsing(Some(0), None, 0., Some(item));
            click(410., 70.);
            assert_eq!(h.action_mode(), 0);
            assert!(matches!(
                h.host
                    .call_returning_data("action_item", vec![h.menu.clone()])
                    .unwrap(),
                Data::Int(3501)
            ));
            h.key(38);
            assert_browsing(Some(0), Some(0), 0., Some(item));
            h.key(42);
            assert_browsing(Some(1), Some(0), 0., Some(3502));
            h.frame(ui.clone(), ox + 410. * scale, 70. * scale, false);
            assert_browsing(Some(0), Some(0), 0., Some(3501));
            h.key(51);
            h.key(51);
            expected.equip_from_inventory(0, 3501, &custom).unwrap();
            assert_browsing(Some(0), None, 0., Some(3501));
            assert_eq!(h.bridge.inventory_item(2, 0, 0), 3502);
            h.key(5);
            assert_browsing(Some(0), None, 0., Some(3502));
            h.key(17);
            h.key(51);
            h.key(51);
            expected.equip_from_inventory(0, 3502, &custom).unwrap();
            assert_browsing(Some(0), None, 0., Some(3502));
            click(750., 476.);
            assert_browsing(None, None, 0., None);
            click(750., 245.);
            assert_browsing(Some(0), None, 0., Some(3501));
            h.key(51);
            h.key(51);
            expected.equip_from_inventory(0, 3501, &custom).unwrap();
            assert_browsing(Some(0), None, 0., Some(3501));
            h.key(51);
            h.key(42);
            h.key(51);
            click(328.5, 320.);
            expected.discard_item(3502, &custom).unwrap();
            assert_eq!(h.action_mode(), -1);
            assert_browsing(Some(0), None, 0., Some(3503));
            click(750., 476.);
            assert_browsing(None, None, 0., None);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
        }
    }
}

#[test]
fn keyboard_menu_uses_and_equips_authoritative_state_without_wasting_items() {
    let h = Harness::new();
    h.key(38);
    assert_eq!(h.bridge.active_tab(), 0);
    assert!(h.state.borrow().menu_input_blocked());
    h.key(28);
    assert_eq!(h.bridge.active_tab(), 1);
    h.key(0);
    assert_eq!(h.state.borrow().state().player(0).unwrap().hp, 210);
    assert_eq!(h.bridge.item_quantity(3000), 1);
    h.key(0);
    assert_eq!(h.bridge.item_quantity(3000), 1);
    h.key(42);
    h.key(0);
    assert_eq!(h.bridge.item_quantity(3001), 2);
    h.key(29);
    h.key(0);
    assert_eq!(h.bridge.equipped_item(0, 0), 3502);
    assert_eq!(h.bridge.item_quantity(3501), 1);
    assert_eq!(h.bridge.item_quantity(3502), 0);
    h.key(38);
    assert_eq!(h.bridge.active_tab(), -1);
    assert!(!h.bridge.equip(0, 3501));
    assert!(!h.state.borrow().state().player_locked());
}

#[test]
fn mouse_press_latching_respects_letterboxing_and_disabled_tabs() {
    let h = Harness::new();
    let (recorder, ui) = RecordingUiHost::create();
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());
    recorder.set_display_size(1600, 600);
    h.key(38);
    h.frame(ui.clone(), 0.0, 0.0, false);
    h.state.borrow_mut().state_mut().grant_menu(1, false);
    h.frame(ui.clone(), 560.0, 560.0, true);
    h.frame(ui.clone(), 560.0, 560.0, false);
    assert_eq!(h.bridge.active_tab(), 0);
    h.state.borrow_mut().state_mut().grant_menu(1, true);
    h.frame(ui.clone(), 560.0, 560.0, true);
    h.frame(ui.clone(), 0.0, 0.0, false);
    assert_eq!(h.bridge.active_tab(), 0);
    h.frame(ui.clone(), 560.0, 560.0, true);
    h.frame(ui.clone(), 560.0, 560.0, false);
    assert_eq!(h.bridge.active_tab(), 1);
    assert!(!recorder.calls.borrow().is_empty());
    assert!(
        !recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::FillRect { a, .. } if *a > 0.8))
    );
}

#[test]
fn bitmap_levels_preserve_native_chinese_numerals_blank_rows_and_centering() {
    let host = ScriptHost::new();
    host.set_script_assets(install_script_assets());
    host.load_source(r#"
        import radiance;
        import yaobow.openpal4.native_layout as native;
        import radiance_scripting.ui as gui;
        pub fn paint(ui: &radiance.IUiHost, value: int, scale: float, missing: int) -> int {
            let layout = native.make(null);
            let mut glyphs: array<&native.Sprite> = [];
            let mut sizes: array<gui.Rect> = [];
            for digit in Range(0,10) {
                glyphs.push(&native.Sprite(987,(digit as float)/10.0,0.0,((digit+1) as float)/10.0,1.0));
                sizes.push(gui.Rect(0.0,0.0,15.0,12.0));
            }
            let font = if missing != 0 { native.bitmap_font(layout,"missing") } else { &native.BitmapFont(layout,glyphs,sizes) };
            if font.level(ui,value,gui.Rect(121.0,29.0,18.0,71.0),80.0,25.0,scale) { 1 } else { 0 }
        }
    "#).unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    let ui = host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    host.root(ui.clone());
    for scale in [1.0f32, 1.5, 2.0] {
        for (value, rows, line_count) in [
            (0, vec![(0, 0)], 1),
            (1, vec![(1, 0)], 3),
            (9, vec![(9, 0)], 3),
            (10, vec![(1, 0), (0, 2)], 5),
            (11, vec![(1, 0), (0, 1), (1, 2)], 5),
            (20, vec![(2, 0), (0, 2)], 5),
            (99, vec![(9, 0), (0, 1), (9, 2)], 5),
            (100, vec![(0, 0)], 1),
        ] {
            recorder.calls.borrow_mut().clear();
            let painted = host
                .call_returning_data(
                    "paint",
                    vec![
                        ui.clone(),
                        Data::Int(value),
                        Data::Float(scale as f64),
                        Data::Int(0),
                    ],
                )
                .unwrap();
            assert!(matches!(painted, Data::Int(1)));
            let calls = recorder.calls.borrow();
            assert_eq!(calls.len(), rows.len());
            for (call, (digit, row)) in calls.iter().zip(&rows) {
                let UiCall::ImageRect {
                    texture_com_id,
                    x0,
                    y0,
                    x1,
                    y1,
                    u0,
                    u1,
                    ..
                } = call
                else {
                    panic!("expected glyph image");
                };
                let x = 122.5;
                let y = 29.0 + (71.0 - line_count as f32 * 12.0) / 2.0 + *row as f32 * 12.0;
                assert_eq!(*texture_com_id, 987);
                assert_eq!(
                    [*x0, *y0, *x1, *y1],
                    [
                        80.0 + x * scale,
                        25.0 + y * scale,
                        80.0 + (x + 15.0) * scale,
                        25.0 + (y + 12.0) * scale
                    ]
                );
                assert_eq!(
                    (*u0, *u1),
                    (*digit as f32 / 10.0, (*digit + 1) as f32 / 10.0)
                );
            }
        }
    }
    recorder.calls.borrow_mut().clear();
    let painted = host
        .call_returning_data(
            "paint",
            vec![ui, Data::Int(10), Data::Float(1.0), Data::Int(1)],
        )
        .unwrap();
    assert!(matches!(painted, Data::Int(0)));
    assert!(recorder.calls.borrow().is_empty());
}

#[test]
fn native_portrait_opens_menu_and_native_close_consumes_input_at_multiple_sizes() {
    for (width, height, ox, oy, scale) in [
        (800, 600, 0.0, 0.0, 1.0),
        (1600, 600, 400.0, 0.0, 1.0),
        (1600, 900, 200.0, 0.0, 1.5),
        (1600, 1200, 0.0, 0.0, 2.0),
        (800, 800, 0.0, 100.0, 1.0),
    ] {
        let h = Harness::new();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.frame(ui.clone(), 0.0, 0.0, false);
        h.frame(ui.clone(), ox + 748.0 * scale, oy + 48.0 * scale, true);
        h.frame(ui.clone(), ox + 748.0 * scale, oy + 48.0 * scale, false);
        assert_eq!(h.bridge.active_tab(), 0);
        h.frame(ui.clone(), 0.0, 0.0, false);
        // The removed custom top tab must no longer accept clicks.
        h.frame(ui.clone(), ox + 175.0 * scale, oy + 42.0 * scale, true);
        h.frame(ui.clone(), ox + 175.0 * scale, oy + 42.0 * scale, false);
        assert_eq!(h.bridge.active_tab(), 0);
        h.frame(ui.clone(), ox + 774.0 * scale, oy + 574.0 * scale, true);
        h.frame(ui.clone(), ox + 774.0 * scale, oy + 574.0 * scale, false);
        assert_eq!(h.bridge.active_tab(), -1);
        assert!(h.state.borrow().menu_input_blocked());
        h.bridge.inner::<Pal4MenuState>().set_available(false);
        h.frame(ui.clone(), ox + 748.0 * scale, oy + 48.0 * scale, true);
        h.frame(ui, ox + 748.0 * scale, oy + 48.0 * scale, false);
        assert_eq!(h.bridge.active_tab(), -1);
    }
}

#[test]
fn property_and_equipment_descriptions_use_native_special_character_wrapping() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let saves = SystemSaves::new();
        let mut definitions = catalog();
        let custom = Rc::get_mut(&mut definitions).unwrap();
        let description = "甲".repeat(22) + "，乙";
        for item in custom.properties.values_mut() {
            item.description = description.clone();
        }
        for item in custom.equipment.values_mut() {
            item.description = description.clone();
        }
        let h = Harness::with_catalog(saves.namespace(), definitions);
        let original = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create_with_formatter(Rc::new(
            shared::compat::oiram::OiramRichTextFormatter,
        ));
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        for (tab, top, spacing) in [(1, 250., 10.), (2, 196., 9.)] {
            assert!(h.bridge.open(tab));
            h.key(-1);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let calls = recorder.calls.borrow();
            let lines: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { x, y, s, .. } if s.contains('甲') => {
                        Some((*x, *y, s.as_str()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(lines.len(), 22);
            for (index, (x, y, text)) in lines.iter().take(21).enumerate() {
                let expected_x = ox + (387. + index as f64 * (13. + 13. / 21.)) * scale;
                assert!((*x as f64 - expected_x).abs() < 0.001);
                assert_eq!(*y, (top * scale) as f32);
                assert_eq!(*text, "甲");
            }
            assert_eq!(
                lines[21],
                (
                    (ox + 387. * scale) as f32,
                    ((top + 13. + spacing) * scale) as f32,
                    "甲，乙",
                )
            );
            assert!(calls.iter().any(|call| matches!(
                call, UiCall::NativeTextStyle { font_idx: 1, width, line_space }
                    if (*width as f64-292.*scale).abs()<0.001
                        && (*line_space as f64-spacing*scale).abs()<0.001
            )));
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                original
            );
        }
    }
}

#[test]
fn native_inventory_click_opens_actions_then_requires_an_explicit_use_target() {
    let h = Harness::new();
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());
    h.key(38);
    h.key(28);
    h.frame(ui.clone(), 0.0, 0.0, false);
    assert_eq!(
        h.bridge.item_description(3000),
        "A recovery description longer than twenty four characters",
        "description wrapping belongs to the measured native font renderer"
    );
    assert!(recorder.calls.borrow().iter().any(|call| {
        matches!(call, UiCall::NativeTextStyle { font_idx: 1, width, line_space }
            if *width == 292. && *line_space == 10.)
    }));
    assert!(
        !recorder
            .calls
            .borrow()
            .iter()
            .any(|call| { matches!(call, UiCall::TextAt { s, .. } if s.contains("Space")) })
    );
    assert!(recorder.calls.borrow().iter().any(|call| {
        matches!(call, UiCall::TextAt { s, r, g, b, .. }
            if s == "Item 3000" && *r == 0. && *g == 0. && *b == 0.)
    }));
    h.frame(ui.clone(), 410.0, 70.0, true);
    h.frame(ui.clone(), 200.0, 400.0, false);
    assert_eq!(h.bridge.item_quantity(3000), 2);
    h.frame(ui.clone(), 410.0, 70.0, true);
    h.frame(ui.clone(), 410.0, 70.0, false);
    assert_eq!(h.bridge.item_quantity(3000), 2);
    assert_eq!(h.action_mode(), 0);
    h.click(&ui, 440., 85.);
    assert_eq!(h.action_mode(), 1);
    assert_eq!(h.bridge.item_quantity(3000), 2);
    h.click(&ui, 246., 150.);
    assert_eq!(h.bridge.item_quantity(3000), 1);
    assert_eq!(h.state.borrow().state().player(0).unwrap().hp, 210);
    assert_eq!(h.action_mode(), 1);
    h.click(&ui, 246., 150.);
    assert_eq!(
        h.bridge.item_quantity(3000),
        1,
        "no effect must not spend stock"
    );
    assert_eq!(h.action_mode(), 3);
}

#[test]
fn item_targets_capture_outside_input_dismiss_without_popup_and_use_the_clicked_party_member() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().set_in_team(1, true);
            session.state_mut().player_mut(1).hp = 20;
        }
        h.key(38);
        h.key(28);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
        click(410., 70.);
        click(440., 85.);
        assert_eq!(h.action_mode(), 1);
        h.key(29);
        h.key(42);
        assert_eq!(
            h.bridge.active_tab(),
            1,
            "target selection must capture tab and list keys"
        );
        click(250., 560.);
        assert_eq!(
            h.bridge.active_tab(),
            1,
            "outside input must not click through to a tab"
        );
        assert_eq!(h.action_mode(), 1);
        h.key(38);
        assert_eq!(h.action_mode(), -1);
        assert_eq!(h.bridge.item_quantity(3000), 2);
        h.frame(ui.clone(), 0., 0., false);
        click(410., 70.);
        assert_eq!(h.action_mode(), 0);
        h.key(38);
        assert_eq!(h.action_mode(), -1);
        assert_eq!(h.bridge.active_tab(), 1);
        h.frame(ui.clone(), 0., 0., false);
        click(410., 70.);
        click(440., 85.);
        click(386., 150.);
        assert_eq!(h.bridge.item_quantity(3000), 1);
        assert_eq!(
            h.action_mode(),
            1,
            "remaining stock keeps the selector open"
        );
        assert_eq!(h.state.borrow().state().player(0).unwrap().hp, 10);
        assert_eq!(h.state.borrow().state().player(1).unwrap().hp, 210);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| { matches!(call, UiCall::TextAt { s, .. } if s == "210/210") }),
            "the retained selector must refresh resources"
        );
        h.key(29);
        assert_eq!(h.bridge.active_tab(), 1);
        h.state.borrow_mut().state_mut().grant_menu(1, false);
        click(246., 150.);
        assert_eq!(h.bridge.item_quantity(3000), 1);
        assert_eq!(h.state.borrow().state().player(0).unwrap().hp, 10);
        h.state.borrow_mut().state_mut().grant_menu(1, true);
        let x = ox + 246. * scale;
        let y = 150. * scale;
        h.frame(ui.clone(), x, y, true);
        h.frame(ui.clone(), x, y, true);
        assert_eq!(
            h.bridge.item_quantity(3000),
            1,
            "held input must not repeat use"
        );
        h.frame(ui.clone(), x, y, false);
        assert_eq!(h.bridge.item_quantity(3000), 0);
        assert_eq!(h.state.borrow().state().player(0).unwrap().hp, 210);
        assert_eq!(h.action_mode(), -1, "exhausting stock closes the selector");
        h.frame(ui.clone(), x, y, false);
        assert_eq!(h.bridge.item_quantity(3000), 0);
    }
}

#[test]
fn selector_dismissal_preserves_rows_and_targeted_use_rebuilds_without_retargeting() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for target in [1, 3] {
            let mut custom = catalog();
            let definitions = Rc::get_mut(&mut custom).unwrap();
            definitions.skills.get_mut(&7200).unwrap().parameters[4] = 10.;
            for id in 3020..3034 {
                let mut item = definitions.properties[&3000].clone();
                item.id = id;
                item.name = format!("Recovery {id}");
                item.target = target;
                definitions.properties.insert(id, item);
            }
            for item in definitions.properties.values_mut() {
                item.description = format!("Recovery detail {}", item.id);
            }
            let h = Harness::with_catalog("OpenPAL4", custom.clone());
            {
                let mut session = h.state.borrow_mut();
                for id in 3020..3034 {
                    session.state_mut().add_property(id, 2, &custom).unwrap();
                }
                for role in 0..4 {
                    session
                        .state_mut()
                        .set_in_team(role, role == 0 || role == 3);
                    let player = session.state_mut().player_mut(role);
                    player.hp = 10;
                    player.max_hp = 210;
                }
            }
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            h.key(38);
            h.key(28);
            let mut expected = h.state.borrow().state().clone();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
            h.frame(ui.clone(), 0., 0., false);
            click(750., 245.);
            h.key(41);
            recorder.set_mouse_wheel(-0.5);
            h.frame(ui.clone(), ox + 410. * scale, 150. * scale, false);
            recorder.set_mouse_wheel(0.);
            click(410., 150.);
            let item = h.bridge.inventory_item(1, 0, 4);
            assert!(item > 0 && item != 3000);
            click(440., 165.);
            assert_eq!(h.action_mode(), 1);
            assert!(matches!(
                h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                Data::Float(value) if (value-34.15).abs()<0.001
            ));
            let before = serde_json::to_value(h.state.borrow().state()).unwrap();
            for escape in [true, false] {
                click(250., 560.);
                assert_eq!(h.action_mode(), 1, "outside clicks must not dismiss");
                assert_eq!(
                    h.bridge.active_tab(),
                    1,
                    "outside clicks must not switch tabs"
                );
                if escape {
                    h.key(38);
                } else {
                    click(352.5, 438.);
                }
                assert_eq!(
                    h.action_mode(),
                    -1,
                    "dismissal must not reopen item actions"
                );
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                {
                    let calls = recorder.calls.borrow();
                    for texture in [9001, 9002] {
                        let ys: Vec<_> = calls
                            .iter()
                            .filter_map(|call| match call {
                                UiCall::ImageRect {
                                    texture_com_id, y0, ..
                                } if *texture_com_id == texture => Some(*y0),
                                _ => None,
                            })
                            .collect();
                        assert_eq!(ys, vec![((65. + 4. * 27. - 34.15) * scale) as f32]);
                    }
                    assert!(calls.iter().any(|call| matches!(
                        call, UiCall::TextAt { s, .. } if s == &format!("Recovery detail {item}")
                    )));
                }
                assert!(matches!(
                    h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                    Data::Float(value) if (value-34.15).abs()<0.001
                ));
                assert!(matches!(
                    h.host
                        .call_returning_data("tick", vec![h.menu.clone()])
                        .unwrap(),
                    Data::Int(4)
                ));
                assert_eq!(
                    serde_json::to_value(h.state.borrow().state()).unwrap(),
                    before
                );
                click(410., 150.);
                click(440., 165.);
                assert_eq!(h.action_mode(), 1);
            }
            for remaining in [1, 0] {
                click(250., 150.);
                assert!(expected.use_property(0, item, &custom));
                expected.record_property_use(0, item);
                assert_eq!(h.bridge.item_quantity(item), remaining);
                assert_eq!(h.bridge.item_quantity(3000), 2);
                assert_eq!(h.action_mode(), if remaining > 0 { 1 } else { -1 });
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                let calls = recorder.calls.borrow();
                assert!(!calls.iter().any(|call| matches!(
                    call,
                    UiCall::ImageRect {
                        texture_com_id: 9001,
                        ..
                    }
                )));
                let ys: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id: 9002,
                            y0,
                            ..
                        } => Some(*y0),
                        _ => None,
                    })
                    .collect();
                assert_eq!(ys, vec![(65. * scale) as f32]);
                let details: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::TextAt { s, .. } if s.starts_with("Recovery detail ") => {
                            Some(s.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    details,
                    vec![if remaining > 0 {
                        custom.properties[&item].description.as_str()
                    } else {
                        "Recovery detail 3033"
                    }]
                );
                assert!(matches!(
                    h.host
                        .call_returning_data("scroll", vec![h.menu.clone()])
                        .unwrap(),
                    Data::Float(0.)
                ));
                assert!(matches!(
                    h.host
                        .call_returning_data("tick", vec![h.menu.clone()])
                        .unwrap(),
                    Data::Int(0)
                ));
                assert_eq!(
                    serde_json::to_value(h.state.borrow().state()).unwrap(),
                    serde_json::to_value(&expected).unwrap()
                );
            }
        }
    }
}

#[test]
fn whole_party_recovery_requires_target_confirmation_and_spends_one_copy_per_use() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        let catalog = h.state.borrow().catalog();
        {
            let mut session = h.state.borrow_mut();
            let state = session.state_mut();
            state.add_property(3003, 2, &catalog).unwrap();
            state.set_in_team(1, true);
            state.player_mut(1).hp = 20;
            state.set_in_team(2, true);
            state.player_mut(2).hp = 0;
            state.player_mut(3).hp = 35;
        }
        h.key(38);
        h.key(28);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
        let snapshot = || serde_json::to_value(h.state.borrow().state()).unwrap();
        let before = snapshot();
        click(410., 70.);
        click(440., 85.);
        assert_eq!(h.action_mode(), 1);
        assert_eq!(
            snapshot(),
            before,
            "opening a party selector cannot spend stock"
        );
        h.key(38);
        assert_eq!(h.action_mode(), -1);
        assert_eq!(
            snapshot(),
            before,
            "cancelling must not apply any party effect"
        );
        h.frame(ui.clone(), 0., 0., false);
        click(410., 70.);
        click(440., 85.);
        click(400., 150.);
        assert_eq!(h.action_mode(), 1);
        assert_eq!(
            snapshot(),
            before,
            "dead portraits cannot confirm party use"
        );
        click(80., 150.);
        assert_eq!(h.bridge.item_quantity(3003), 1);
        assert_eq!(h.action_mode(), 1);
        for (role, hp) in [(0, 210), (1, 210), (2, 0), (3, 35)] {
            assert_eq!(h.state.borrow().state().player(role).unwrap().hp, hp);
        }
        let before = snapshot();
        click(220., 150.);
        assert_eq!(h.action_mode(), 3);
        assert_eq!(
            snapshot(),
            before,
            "a full party must not spend another copy"
        );
        click(400., 320.);
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().player_mut(1).hp = 20;
        }
        click(410., 70.);
        click(440., 85.);
        click(80., 150.);
        assert_eq!(h.state.borrow().state().player(1).unwrap().hp, 210);
        assert_eq!(h.bridge.item_quantity(3003), 0);
        assert_eq!(h.action_mode(), -1);
    }
}

#[test]
fn native_list_columns_clip_long_names_separately_and_exclude_the_left_frame_from_popup_hits() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for item in definitions.properties.values_mut() {
            item.name = format!("{} {}", item.id, "Long name ".repeat(12));
        }
        for item in definitions.equipment.values_mut() {
            item.name = format!("{} {}", item.id, "Long name ".repeat(12));
        }
        let h = Harness::with_catalog("OpenPAL4", custom);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        for tab in [1, 2] {
            assert!(h.bridge.open(tab));
            h.key(-1);
            let before = serde_json::to_value(h.state.borrow().state()).unwrap();
            let first = h.bridge.inventory_item(tab, -1, 0);
            let name = h.bridge.item_name(first).to_owned();
            let value = if tab == 1 {
                h.bridge.item_quantity(first).to_string()
            } else {
                h.bridge.equipment_level_limit(0, first).to_string()
            };
            let (left, owner_width, first_fraction, second_fraction) = if tab == 1 {
                (377., 306., 0.5, 0.4)
            } else {
                (379., 304., 0.6, 0.35)
            };
            let column_width = |fraction: f64| (owner_width * scale * fraction + 0.5_f64).trunc();
            let first_width = column_width(first_fraction);
            let second_width = column_width(second_fraction);
            let body_x = ox + (left + 2.) * scale;
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            {
                let calls = recorder.calls.borrow();
                for (text, start, span) in [
                    (&name, body_x, first_width),
                    (&value, body_x + first_width, second_width),
                ] {
                    let index = calls
                        .iter()
                        .position(|call| {
                            matches!(
                                call, UiCall::TextAt { s, x, y, .. }
                                if s == text && (*x-(start+7.*scale) as f32).abs()<0.001
                                    && (*y-(71.*scale) as f32).abs()<0.001
                            )
                        })
                        .expect("each cell has its own native column origin and seven-pixel inset");
                    let clip = calls[..index]
                        .iter()
                        .rposition(|call| matches!(call, UiCall::ClipRect { .. }))
                        .unwrap();
                    assert!(
                        matches!(
                            calls[clip], UiCall::ClipRect { x0, y0, x1, y1 }
                            if (x0-start as f32).abs()<0.001 && (x1-(start+span) as f32).abs()<0.001
                                && y0 == (65.*scale) as f32 && y1 == (92.*scale) as f32
                        ),
                        "long names must stop at their own column, not extend into the value column"
                    );
                }
                assert!(
                    calls.iter().any(|call| matches!(
                        call, UiCall::ClipRect { x0, y0, x1, y1 }
                        if *x0 == body_x as f32 && *x1 == (ox+651.*scale) as f32
                            && *y0 == (63.*scale) as f32
                            && *y1 == ((if tab == 1 { 222. } else { 168. })*scale) as f32
                    )),
                    "the outer list clip also excludes the scrollbar and left frame"
                );
            }
            h.click(&ui, ox + (left + 1.) * scale, 70. * scale);
            assert_eq!(
                h.action_mode(),
                -1,
                "the native click event excludes the frame"
            );
            h.click(&ui, ox + (left + 3.) * scale, 70. * scale);
            assert_eq!(
                h.action_mode(),
                0,
                "row hits are not restricted to the text inset"
            );
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
            h.click(&ui, ox + 650. * scale, 70. * scale);
            assert_eq!(
                h.action_mode(),
                0,
                "the visible part of the second column remains interactive"
            );
            h.key(38);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before
            );
        }
    }
}

#[test]
fn native_list_dividers_follow_columns_and_remain_below_row_brushes_in_empty_lists() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        h.host
            .call_void("record_row_art", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        for tab in [1, 2] {
            assert!(h.bridge.open(tab));
            h.key(-1);
            let draw = |hovered, selected| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), 0., 0., false);
                let calls = recorder.calls.borrow();
                let mut dividers = Vec::new();
                let mut brushes = Vec::new();
                for (index, call) in calls.iter().enumerate() {
                    if let UiCall::ImageRect {
                        texture_com_id,
                        x0,
                        y0,
                        x1,
                        y1,
                        ..
                    } = call
                    {
                        if *texture_com_id == 9200 {
                            dividers.push((index, [*x0, *y0, *x1, *y1]));
                        } else if *texture_com_id == 9001 || *texture_com_id == 9002 {
                            brushes.push((index, *texture_com_id));
                        }
                    }
                }
                let (left, first, second, bottom) = if tab == 1 {
                    (379., 153., 122.4, 222.)
                } else {
                    (381., 182.4, 106.4, 168.)
                };
                let first: f64 = first * scale;
                let second: f64 = second * scale;
                let first = (first + 0.5).trunc();
                let second = (second + 0.5).trunc();
                let expected: Vec<_> = [(37., 59.), (63., bottom)]
                    .into_iter()
                    .flat_map(|(top, bot)| {
                        [first, first + second].into_iter().map(move |column| {
                            [
                                (ox + (left - 2.) * scale + column) as f32,
                                (top * scale) as f32,
                                (ox + left * scale + column) as f32,
                                (bot * scale) as f32,
                            ]
                        })
                    })
                    .collect();
                assert_eq!(
                    dividers.iter().map(|(_, rect)| *rect).collect::<Vec<_>>(),
                    expected,
                    "each divider ends on its accumulated column edge, not its center"
                );
                let last = dividers.last().unwrap().0;
                assert!(brushes.iter().all(|(index, _)| *index > last));
                assert_eq!(brushes.iter().any(|(_, id)| *id == 9002), hovered);
                assert_eq!(brushes.iter().any(|(_, id)| *id == 9001), selected);
                let clip = calls[..dividers[2].0]
                    .iter()
                    .rposition(|call| matches!(call, UiCall::ClipRect { .. }))
                    .unwrap();
                assert!(
                    matches!(
                        calls[clip], UiCall::ClipRect { x0, x1, y0, y1 }
                        if x0 == (ox+left*scale) as f32 && x1 == (ox+651.*scale) as f32
                            && y0 == (63.*scale) as f32 && y1 == (bottom*scale) as f32
                    ),
                    "overflowing final-column imagery must remain inside the row clip"
                );
            };
            draw(true, false);
            h.click(&ui, ox + 410. * scale, 70. * scale);
            assert_eq!(h.action_mode(), 0);
            draw(true, true);
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
            h.click(&ui, ox + 750. * scale, 300. * scale);
            assert_eq!(h.bridge.inventory_count(tab, 1), 0);
            draw(false, false);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before
            );
        }
    }
}

#[test]
fn native_list_header_and_vertical_geometry_separate_paint_and_hit_origins() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        h.host
            .call_void("record_row_art", vec![h.menu.clone()])
            .unwrap();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        for tab in [1, 2] {
            assert!(h.bridge.open(tab));
            h.key(-1);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let calls = recorder.calls.borrow();
            let (left, list_w, list_h, f0, f1) = if tab == 1 {
                (379., 306., 189., 0.5, 0.4)
            } else {
                (381., 304., 135., 0.6, 0.35)
            };
            let c0 = (list_w * f0 * scale + 0.5_f64).trunc() / scale;
            let c1 = (list_w * f1 * scale + 0.5_f64).trunc() / scale;
            let label = |id| {
                calls.iter().find_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id,
                        x0,
                        y0,
                        x1,
                        y1,
                        ..
                    } if *texture_com_id == id => Some([*x0, *y0, *x1, *y1]),
                    _ => None,
                })
            };
            let expect_label = |seg_x: f64, seg_w: f64| {
                let lx = seg_x + (seg_w - 42.) * 0.5;
                [
                    (ox + lx * scale) as f32,
                    (39.5 * scale) as f32,
                    (ox + (lx + 37.) * scale) as f32,
                    (56.5 * scale) as f32,
                ]
            };
            assert_eq!(label(9201), Some(expect_label(left, c0)));
            assert_eq!(label(9202), Some(expect_label(left + c0, c1)));
            let header_sep = calls.iter().any(|call| {
                matches!(
                    call,
                    UiCall::ImageRect { texture_com_id: 9203, x0, y0, x1, y1, .. }
                    if *x0 == (ox + left * scale) as f32
                        && *y0 == (59. * scale) as f32
                        && *x1 == (ox + 651. * scale) as f32
                        && *y1 == (63. * scale) as f32
                )
            });
            assert!(header_sep, "header bottom gy0:xian must span y=59..63");
            let hover_y = calls.iter().find_map(|call| match call {
                UiCall::ImageRect {
                    texture_com_id: 9002,
                    y0,
                    y1,
                    ..
                } => Some((*y0, *y1)),
                _ => None,
            });
            assert_eq!(
                hover_y,
                Some(((65. * scale) as f32, (92. * scale) as f32)),
                "Oiram renderer adds +2px to row paint Y (63 + 2 = 65)"
            );
            let paint_clip = calls.iter().any(|call| {
                matches!(
                    call,
                    UiCall::ClipRect { x0, y0, x1, y1 }
                    if *x0 == (ox + left * scale) as f32
                        && *y0 == (63. * scale) as f32
                        && *x1 == (ox + 651. * scale) as f32
                        && *y1 == ((35. + list_h - 2.) * scale) as f32
                )
            });
            assert!(
                paint_clip,
                "body clip must start at y=63 and end at list.y+list.h-2"
            );
            drop(calls);

            // Header and header-separator clicks must not open row 0.
            h.click(&ui, ox + (left + 10.) * scale, 45. * scale);
            assert_eq!(h.action_mode(), -1);
            h.click(&ui, ox + (left + 10.) * scale, 61. * scale);
            assert_eq!(h.action_mode(), -1);
            // Unshifted getItemAtPoint row 0 top (y=63.5, above +2px paint brush at 65) opens row 0.
            h.click(&ui, ox + (left + 10.) * scale, 63.5 * scale);
            assert_eq!(h.action_mode(), 0);
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before
            );
        }
    }
}

#[test]
fn item_hover_refreshes_details_without_clicking_or_overriding_stationary_keyboard_input() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for tab in [1, 2] {
            let mut custom = catalog();
            let definitions = Rc::get_mut(&mut custom).unwrap();
            for item in definitions.properties.values_mut() {
                item.description = format!("Property detail {}", item.id);
            }
            for item in definitions.equipment.values_mut() {
                item.description = format!("Equipment detail {}", item.id);
            }
            let h = Harness::with_catalog("OpenPAL4", custom);
            h.state.borrow_mut().state_mut().add_equipment(3501, 1);
            h.key(38);
            h.key(27 + tab);
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let first = if tab == 2 {
                h.bridge.equipment_item(0, -1, 0)
            } else {
                h.bridge.inventory_item(tab, -1, 0)
            };
            let second = if tab == 2 {
                h.bridge.equipment_item(0, -1, 1)
            } else {
                h.bridge.inventory_item(tab, -1, 1)
            };
            assert!(first > 0 && second > 0 && first != second);
            let prefix = if tab == 1 { "Property" } else { "Equipment" };
            let draw = |x, y, item| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + x * scale, y * scale, false);
                let expected = format!("{prefix} detail {item}");
                assert!(
                    recorder.calls.borrow().iter().any(|call| matches!(
                        call, UiCall::TextAt { s, .. } if s == &expected
                    )),
                    "tab {tab} pointer ({x},{y}) must show {expected}"
                );
            };
            draw(0., 0., first);
            let before = serde_json::to_value(h.state.borrow().state()).unwrap();
            draw(410., 100., second);
            draw(670., 140., second);
            draw(500., 10., second);
            draw(200., 300., second);
            draw(-20., 300., second);
            draw(410., 150., second);
            draw(410., 100., second);
            assert_eq!(h.action_mode(), -1);
            assert!(matches!(
                h.host
                    .call_returning_data("tick", vec![h.menu.clone()])
                    .unwrap(),
                Data::Int(0)
            ));
            h.key(40);
            draw(410., 100., first);
            draw(410., 100., first);
            draw(411., 100., second);
            if tab == 1 {
                assert_eq!(second, 3001);
                h.key(0);
                draw(411., 100., second);
                assert_eq!(h.action_mode(), -1);
            }
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before,
                "hovering and browsing must not spend inventory or change party resources"
            );
            h.click(&ui, ox + 411. * scale, 100. * scale);
            assert_eq!(h.action_mode(), 0);
            draw(500., 70., second);
            h.key(38);
            draw(500., 70., second);
            draw(501., 70., first);
            draw(410., 100., second);
            if tab == 1 {
                h.click(&ui, ox + 750. * scale, 245. * scale);
                draw(750., 245., h.bridge.inventory_item(1, 0, 0));
            }
        }
    }
}

#[test]
fn native_hover_initialization_survives_leave_blank_space_keyboard_and_modal_capture() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for tab in [1, 2] {
            let h = Harness::new();
            h.state.borrow_mut().state_mut().add_equipment(3501, 1);
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            if tab == 2 {
                h.state.borrow_mut().state_mut().set_in_team(0, false);
                h.state.borrow_mut().state_mut().set_in_team(1, true);
                assert!(h.bridge.open(tab));
                h.key(-1);
            } else {
                h.key(38);
                h.key(27 + tab);
            }
            let before = serde_json::to_value(h.state.borrow().state()).unwrap();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let draw = |x, y, row: Option<i32>| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + x * scale, y * scale, false);
                let calls = recorder.calls.borrow();
                let images: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id: 9002,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } => Some([*x0, *y0, *x1, *y1]),
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = row
                    .map(|row| {
                        let x = if tab == 1 { 379. } else { 381. };
                        let y = 65. + row as f64 * 27.;
                        [
                            (ox + x * scale) as f32,
                            (y * scale) as f32,
                            (ox + 651. * scale) as f32,
                            ((y + 27.) * scale) as f32,
                        ]
                    })
                    .into_iter()
                    .collect();
                assert_eq!(images, expected, "tab {tab}, pointer ({x},{y})");
            };
            draw(0., 0., Some(0));
            draw(410., 100., Some(1));
            draw(670., 140., Some(1));
            draw(500., 10., Some(1));
            draw(200., 300., Some(1));
            draw(-20., 300., Some(1));
            draw(410., 150., Some(1));
            h.key(40);
            draw(410., 150., Some(0));
            draw(410., 100., Some(1));
            h.key(40);
            draw(410., 100., Some(0));
            draw(411., 100., Some(1));
            h.click(&ui, ox + 411. * scale, 100. * scale);
            assert_eq!(h.action_mode(), 0);
            draw(500., 70., Some(1));
            h.key(38);
            draw(500., 70., Some(1));
            draw(501., 70., Some(0));
            if tab == 1 {
                h.click(&ui, ox + 750. * scale, 245. * scale);
                draw(750., 245., Some(0));
                draw(410., 150., Some(0));
                h.click(&ui, ox + 750. * scale, 480. * scale);
                draw(750., 480., None);
                draw(410., 150., None);
                h.click(&ui, ox + 750. * scale, 245. * scale);
                draw(750., 245., Some(0));
            }
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before
            );
        }
    }
}

#[test]
fn pointer_selection_brush_is_press_driven_and_independent_of_keyboard_hover() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for tab in [1, 2] {
            let h = Harness::new();
            h.state.borrow_mut().state_mut().add_equipment(3501, 1);
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            h.key(38);
            h.key(27 + tab);
            let before = serde_json::to_value(h.state.borrow().state()).unwrap();
            let first = if tab == 2 {
                h.bridge.equipment_item(0, -1, 0)
            } else {
                h.bridge.inventory_item(tab, -1, 0)
            };
            let second = if tab == 2 {
                h.bridge.equipment_item(0, -1, 1)
            } else {
                h.bridge.inventory_item(tab, -1, 1)
            };
            assert!(first > 0 && second > 0 && first != second);
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let draw = |x, y, down, row: Option<i32>| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + x * scale, y * scale, down);
                let images: Vec<_> = recorder
                    .calls
                    .borrow()
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id: 9001,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } => Some([*x0, *y0, *x1, *y1]),
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = row
                    .map(|row| {
                        let x = if tab == 1 { 379. } else { 381. };
                        let y = 65. + row as f64 * 27.;
                        [
                            (ox + x * scale) as f32,
                            (y * scale) as f32,
                            (ox + 651. * scale) as f32,
                            ((y + 27.) * scale) as f32,
                        ]
                    })
                    .into_iter()
                    .collect();
                assert_eq!(
                    images, expected,
                    "tab {tab} {width}x{height}, pointer ({x},{y}), down={down}"
                );
            };
            draw(0., 0., false, None);
            h.key(42);
            draw(0., 0., false, None);
            draw(410., 70., false, None);
            draw(410., 100., true, Some(1));
            assert_eq!(h.action_mode(), -1, "press must not activate an action");
            draw(200., 400., false, Some(1));
            assert_eq!(h.action_mode(), -1, "release outside must not open actions");
            h.key(40);
            draw(200., 400., false, Some(1));
            draw(410., 150., true, None);
            draw(410., 150., false, None);
            draw(410., 70., true, Some(0));
            draw(410., 70., false, Some(0));
            assert_eq!(h.action_mode(), 0);
            draw(500., 100., false, Some(0));
            h.key(38);
            draw(500., 100., false, Some(0));
            h.key(42);
            draw(500., 100., false, Some(0));
            h.click(&ui, ox + 410. * scale, 100. * scale);
            h.key(38);
            draw(0., 0., false, Some(1));
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before
            );
            {
                let mut session = h.state.borrow_mut();
                let quantity = session.state().equipment_count(first);
                session.state_mut().remove_equipment(first, quantity);
            }
            draw(0., 0., false, Some(0));
            {
                let mut session = h.state.borrow_mut();
                let quantity = session.state().equipment_count(second);
                session.state_mut().remove_equipment(second, quantity);
            }
            draw(0., 0., false, None);
            if tab == 1 {
                draw(410., 70., true, Some(0));
                draw(200., 400., false, Some(0));
                h.click(&ui, ox + 750. * scale, 245. * scale);
                draw(750., 245., false, None);
            }
        }
    }
}

#[test]
fn property_category_titles_replace_character_controls_without_disturbing_browsing() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        h.state.borrow_mut().state_mut().player_mut(3).in_team = true;
        for binding in ["record_row_art", "record_property_titles"] {
            h.host.call_void(binding, vec![h.menu.clone()]).unwrap();
        }
        h.key(38);
        h.key(28);
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let draw =
            |title, hovered: Option<i32>, marked: Option<i32>| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                let calls = recorder.calls.borrow();
                let titles: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id,
                            x0,
                            y0,
                            x1,
                            y1,
                            ..
                        } if (9003..9009).contains(texture_com_id) => {
                            Some((*texture_com_id, [*x0, *y0, *x1, *y1]))
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    titles,
                    vec![(
                        9003 + title,
                        [
                            (ox + 484. * scale) as f32,
                            (9. * scale) as f32,
                            (ox + 576. * scale) as f32,
                            (29. * scale) as f32,
                        ],
                    )],
                    "category title at {width}x{height}"
                );
                assert!(!calls.iter().any(
                    |call| matches!(call, UiCall::TextAt { s, .. } if s.starts_with("Role "))
                ));
                for (texture, row) in [(9001, marked), (9002, hovered)] {
                    let ys: Vec<_> = calls
                        .iter()
                        .filter_map(|call| match call {
                            UiCall::ImageRect {
                                texture_com_id, y0, ..
                            } if *texture_com_id == texture => Some(*y0),
                            _ => None,
                        })
                        .collect();
                    let expected: Vec<_> = row
                        .map(|row| ((65. + row as f64 * 27.) * scale) as f32)
                        .into_iter()
                        .collect();
                    assert_eq!(ys, expected, "brush {texture} at {width}x{height}");
                }
                assert!(matches!(
                    h.host
                        .call_returning_data("role", vec![h.menu.clone()])
                        .unwrap(),
                    Data::Int(0)
                ));
                assert_eq!(h.action_mode(), -1);
            };
        draw(0, Some(0), None);
        h.frame(ui.clone(), ox + 410. * scale, 100. * scale, true);
        draw(0, Some(1), Some(1));
        for key in [5, 17] {
            h.key(key);
            draw(0, Some(1), Some(1));
        }
        for x in [392., 666.] {
            h.click(&ui, ox + x * scale, 15. * scale);
            draw(0, Some(1), Some(1));
        }
        for (title, y, populated) in [
            (1, 245., true),
            (2, 300., false),
            (3, 360., false),
            (4, 420., true),
            (5, 480., false),
            (0, 195., true),
        ] {
            h.click(&ui, ox + 750. * scale, y * scale);
            draw(title, populated.then_some(0), None);
        }
        h.click(&ui, ox + 410. * scale, 70. * scale);
        assert_eq!(h.action_mode(), 0, "item actions remain available");
        h.key(38);
        assert_eq!(h.action_mode(), -1);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn equipment_character_switch_rebuilds_cursors_and_scroll_but_preserves_category_and_stock() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for id in 3510..3516 {
            let mut item = definitions.equipment[&3501].clone();
            item.id = id;
            item.name = format!("Sword {id}");
            definitions.equipment.insert(id, item);
        }
        for item in definitions.equipment.values_mut() {
            item.description = format!("Gear detail {}", item.id);
        }
        let h = Harness::with_catalog("OpenPAL4", custom);
        {
            let mut session = h.state.borrow_mut();
            for role in 0..4 {
                session
                    .state_mut()
                    .set_in_team(role, role == 0 || role == 3);
            }
            for id in 3510..3516 {
                session.state_mut().add_equipment(id, 1);
            }
        }
        h.host
            .call_void("record_row_art", vec![h.menu.clone()])
            .unwrap();
        h.key(38);
        h.key(29);
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let frame = |x, y, down| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), ox + x * scale, y * scale, down);
        };
        let assert_rows =
            |role, category, hovered: Option<i32>, marked: Option<i32>, offset: f64| {
                let calls = recorder.calls.borrow();
                for (texture, row) in [(9001, marked), (9002, hovered)] {
                    let images: Vec<_> = calls
                        .iter()
                        .filter_map(|call| match call {
                            UiCall::ImageRect {
                                texture_com_id,
                                x0,
                                y0,
                                x1,
                                y1,
                                ..
                            } if *texture_com_id == texture => Some([*x0, *y0, *x1, *y1]),
                            _ => None,
                        })
                        .collect();
                    let expected: Vec<_> = row
                        .map(|row| {
                            let y = 65. + row as f64 * 27. - offset;
                            [
                                (ox + 381. * scale) as f32,
                                (y * scale) as f32,
                                (ox + 651. * scale) as f32,
                                ((y + 27.) * scale) as f32,
                            ]
                        })
                        .into_iter()
                        .collect();
                    assert_eq!(
                        images, expected,
                        "role {role}, category {category}, texture {texture}"
                    );
                }
                assert!(calls.iter().any(|call| matches!(call,
                UiCall::TextAt { s, .. } if s == &format!("Role {role}"))));
                let details: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::TextAt { s, .. } if s.starts_with("Gear detail ") => {
                            Some(s.clone())
                        }
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = hovered
                    .map(|row| {
                        format!(
                            "Gear detail {}",
                            h.bridge.equipment_item(role, category, row)
                        )
                    })
                    .into_iter()
                    .collect();
                assert_eq!(details, expected);
                let scroll = h
                    .host
                    .call_returning_data("scroll", vec![h.menu.clone()])
                    .unwrap();
                assert!(matches!(scroll, Data::Float(value) if (value-offset).abs()<0.001));
            };
        let browse = || {
            recorder.set_mouse_wheel(-0.5);
            frame(410., 150., false);
            recorder.set_mouse_wheel(0.);
            frame(410., 100., true);
            frame(200., 400., false);
            h.key(42);
            frame(200., 400., false);
        };
        for category in [-1, 0] {
            if category == 0 {
                h.click(&ui, ox + 750. * scale, 245. * scale);
            }
            browse();
            assert_rows(0, category, Some(2), Some(1), 5.45);
            h.click(&ui, ox + 410. * scale, 100. * scale);
            assert_eq!(h.action_mode(), 0);
            h.key(5);
            frame(200., 400., false);
            assert_rows(0, category, Some(1), Some(1), 5.45);
            h.key(38);
            frame(200., 400., false);
            h.key(42);
            h.key(5);
            frame(200., 400., false);
            assert_rows(3, category, Some(0), None, 0.);
            browse();
            assert_rows(3, category, Some(2), Some(1), 5.45);
            frame(390., 15., true);
            assert_rows(3, category, Some(2), Some(1), 5.45);
            frame(390., 15., false);
            assert_rows(0, category, Some(0), None, 0.);
        }
        h.click(&ui, ox + 750. * scale, 480. * scale);
        h.key(5);
        frame(200., 400., false);
        assert_rows(3, 4, None, None, 0.);
        h.click(&ui, ox + 665. * scale, 15. * scale);
        frame(665., 15., false);
        assert_rows(0, 4, None, None, 0.);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
        h.state.borrow_mut().state_mut().set_in_team(3, false);
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        h.click(&ui, ox + 750. * scale, 245. * scale);
        browse();
        h.key(5);
        h.key(17);
        frame(200., 400., false);
        assert_rows(0, 0, Some(2), Some(1), 5.45);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn target_selector_packs_present_roles_and_centers_the_completed_close_click() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for roles in [&[1][..], &[1, 3], &[0, 2, 3], &[0, 1, 2, 3]] {
            let h = Harness::new();
            {
                let mut session = h.state.borrow_mut();
                for role in 0..4 {
                    session.state_mut().set_in_team(role, roles.contains(&role));
                    session.state_mut().player_mut(role).hp = (role as i32 + 1) * 10;
                }
            }
            h.key(38);
            h.key(28);
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            h.frame(ui.clone(), 0., 0., false);
            let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
            click(410., 70.);
            click(440., 85.);
            assert_eq!(h.action_mode(), 1);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let first_slot = if roles.len() < 3 { 1 } else { 0 };
            {
                let calls = recorder.calls.borrow();
                for role in 0..4 {
                    let label = format!("{}/210", (role + 1) * 10);
                    let position = calls.iter().find_map(|call| match call {
                        UiCall::TextAt { s, x, y, .. } if s == &label => Some((*x, *y)),
                        _ => None,
                    });
                    if let Some(ordinal) = roles.iter().position(|&member| member == role) {
                        let x = 69. + (first_slot + ordinal) as f64 * 166.;
                        assert_eq!(
                            position,
                            Some(((ox + x * scale) as f32, (313. * scale) as f32))
                        );
                    } else {
                        assert_eq!(
                            position, None,
                            "absent roles must not leave resource labels"
                        );
                    }
                }
            }
            let left = 19. + first_slot as f64 * 166.;
            click(left + 5., 150.);
            assert_eq!(h.action_mode(), 1);
            assert_eq!(
                h.bridge.item_quantity(3000),
                2,
                "panel margins are not role buttons"
            );
            let last = *roles.last().unwrap();
            click(left + (roles.len() - 1) as f64 * 166. + 80., 150.);
            assert_eq!(h.bridge.item_quantity(3000), 1);
            for role in 0..4 {
                assert_eq!(
                    h.state.borrow().state().player(role).unwrap().hp,
                    if role == last {
                        210
                    } else {
                        (role as i32 + 1) * 10
                    },
                    "the shifted portrait must still target its own member"
                );
            }
            let close_x = left + (roles.len() as f64 * 166. - 129.) / 2. + 66.;
            h.frame(ui.clone(), ox + close_x * scale, 438. * scale, true);
            assert_eq!(h.action_mode(), 1, "pressing close alone must not dismiss");
            h.frame(ui.clone(), ox + close_x * scale, 438. * scale, false);
            assert_eq!(h.action_mode(), -1);
            assert_eq!(h.bridge.item_quantity(3000), 1);
        }
    }
}

#[test]
fn discard_confirmation_wraps_without_losing_item_highlighting() {
    let host = ScriptHost::new();
    host.set_script_assets(install_script_assets());
    host.load_source(r#"
        import radiance;
        import yaobow.openpal4.item_actions;
        import radiance_scripting.ui as gui;
        pub fn draw(ui: &radiance.IUiHost, name: string, scale: float, width: float, height: float) {
            item_actions.confirmation_text(ui,gui.Rect(22.0,18.0,width,height),
                "确定要丢弃所有",name,80.0,25.0,scale);
        }
    "#).unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    let id = host.intern(ui);
    let ui = host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    host.root(ui.clone());
    for scale in [1.0, 1.5, 2.0] {
        for name in [
            "短名",
            "很长的物品名称需要跨行而且保持金色",
            "第一行\n第二行",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        ] {
            recorder.calls.borrow_mut().clear();
            host.call_void(
                "draw",
                vec![
                    ui.clone(),
                    Data::string(name),
                    Data::Float(scale),
                    Data::Float(232.),
                    Data::Float(37.),
                ],
            )
            .unwrap();
            let calls = recorder.calls.borrow();
            let runs: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt {
                        x, y, r, g, b, s, ..
                    } => Some((*x, *y, *r, *g, *b, s.as_str())),
                    _ => None,
                })
                .collect();
            let mut plain = String::new();
            let mut highlighted = String::new();
            for (x, y, r, g, b, text) in &runs {
                assert_eq!(*r, 1.);
                assert!(*x >= (80. + 22. * scale) as f32);
                assert!(*y >= (25. + 18. * scale) as f32);
                assert!(*y < (25. + 55. * scale) as f32);
                let width: f64 = text
                    .chars()
                    .map(|ch| if ch.is_ascii() { 6.5 } else { 13. })
                    .sum();
                assert!((*x as f64 + width * scale) <= 80. + 254. * scale + 0.001);
                if *b == 0. {
                    assert!((*g - 187. / 255.).abs() < 0.0001);
                    highlighted.push_str(text);
                } else {
                    assert_eq!((*g, *b), (1., 1.));
                    plain.push_str(text);
                }
            }
            assert_eq!(highlighted, name.replace('\n', ""));
            assert_eq!(plain, "确定要丢弃所有吗？");
            if name.len() > 20 {
                assert!(
                    runs.iter()
                        .any(|(_, y, ..)| *y > (25. + 18. * scale) as f32)
                );
            }
        }
        recorder.calls.borrow_mut().clear();
        host.call_void(
            "draw",
            vec![
                ui.clone(),
                Data::string("很长的物品名称需要跨行而且保持金色"),
                Data::Float(scale),
                Data::Float(26.),
                Data::Float(13.),
            ],
        )
        .unwrap();
        let calls = recorder.calls.borrow();
        let text: String = calls
            .iter()
            .filter_map(|call| match call {
                UiCall::TextAt { s, .. } => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            text, "确定",
            "hidden rows must not be submitted outside the message area"
        );
    }
}

#[test]
fn property_discard_rebuilds_cursors_and_scroll_only_after_successful_confirmation() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        for item in Rc::get_mut(&mut custom).unwrap().properties.values_mut() {
            item.description = format!("Property detail {}", item.id);
        }
        let h = Harness::with_catalog("OpenPAL4", custom.clone());
        for id in 3120..3133 {
            h.state
                .borrow_mut()
                .state_mut()
                .add_property(id, 2, &custom)
                .unwrap();
        }
        h.host
            .call_void("record_row_art", vec![h.menu.clone()])
            .unwrap();
        h.key(38);
        h.key(28);
        let mut expected = h.state.borrow().state().clone();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
        let assert_rows = |category, row: Option<i32>, marked: Option<i32>, offset: f64| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
            let calls = recorder.calls.borrow();
            for (texture, row) in [(9001, marked), (9002, row)] {
                let ys: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::ImageRect {
                            texture_com_id, y0, ..
                        } if *texture_com_id == texture => Some(*y0),
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = row
                    .map(|row| ((65. + row as f64 * 27. - offset) * scale) as f32)
                    .into_iter()
                    .collect();
                assert_eq!(ys, expected, "brush {texture} at {width}x{height}");
            }
            let details: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } if s.starts_with("Property detail ") => {
                        Some(s.clone())
                    }
                    _ => None,
                })
                .collect();
            let expected: Vec<_> = row
                .map(|row| {
                    format!(
                        "Property detail {}",
                        h.bridge.inventory_item(1, category, row)
                    )
                })
                .into_iter()
                .collect();
            assert_eq!(details, expected);
            assert!(matches!(
                h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                Data::Float(value) if (value-offset).abs()<0.001
            ));
        };
        h.frame(ui.clone(), 0., 0., false);
        click(750., 420.);
        h.key(41);
        recorder.set_mouse_wheel(-0.5);
        h.frame(ui.clone(), ox + 410. * scale, 150. * scale, false);
        recorder.set_mouse_wheel(0.);
        click(410., 150.);
        let discarded = h.bridge.inventory_item(1, 3, 4);
        assert!(discarded > 0);
        click(440., 195.);
        assert_eq!(h.action_mode(), 2);
        assert_rows(3, Some(4), Some(4), 34.15);
        click(453.5, 320.);
        assert_eq!(h.action_mode(), 0);
        assert_rows(3, Some(4), Some(4), 34.15);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        click(440., 195.);
        h.state.borrow_mut().state_mut().grant_menu(1, false);
        click(328.5, 320.);
        assert_eq!(h.action_mode(), 3);
        h.state.borrow_mut().state_mut().grant_menu(1, true);
        click(393.5, 320.);
        assert_eq!(h.action_mode(), -1);
        assert_rows(3, Some(4), Some(4), 34.15);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        click(410., 150.);
        click(440., 195.);
        click(328.5, 320.);
        assert_eq!(h.action_mode(), -1);
        assert_rows(3, Some(0), None, 0.);
        assert!(matches!(
            h.host
                .call_returning_data("tick", vec![h.menu.clone()])
                .unwrap(),
            Data::Int(0)
        ));
        expected.discard_item(discarded, &custom).unwrap();
        assert_eq!(h.bridge.item_quantity(discarded), 0);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        click(750., 245.);
        for remaining in [1, 0] {
            let discarded = h.bridge.inventory_item(1, 0, 0);
            click(410., 70.);
            click(440., 115.);
            click(328.5, 320.);
            assert_eq!(h.action_mode(), -1);
            assert_rows(0, (remaining > 0).then_some(0), None, 0.);
            expected.discard_item(discarded, &custom).unwrap();
            assert_eq!(h.bridge.inventory_count(1, 0), remaining);
        }
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
    }
}

#[test]
fn equipment_discard_rebuilds_after_success_but_preserves_failed_and_cancelled_browsing() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for stock in [1, 2] {
            let mut custom = catalog();
            let definitions = Rc::get_mut(&mut custom).unwrap();
            for id in 3503..3519 {
                let mut item = definitions.equipment[&3502].clone();
                item.id = id;
                item.name = format!("Sword {id}");
                definitions.equipment.insert(id, item);
            }
            for item in definitions.equipment.values_mut() {
                item.description = format!("Equipment detail {}", item.id);
            }
            let h = Harness::with_catalog("OpenPAL4", custom.clone());
            {
                let mut session = h.state.borrow_mut();
                for id in 3503..3519 {
                    session.state_mut().add_equipment(id, stock);
                }
                session.state_mut().add_equipment(3558, 2);
            }
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            h.key(38);
            h.key(29);
            let mut expected = h.state.borrow().state().clone();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
            let assert_rows = |category, row: Option<i32>, marked: Option<i32>, offset: f64| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                let calls = recorder.calls.borrow();
                for (texture, row) in [(9001, marked), (9002, row)] {
                    let ys: Vec<_> = calls
                        .iter()
                        .filter_map(|call| match call {
                            UiCall::ImageRect {
                                texture_com_id, y0, ..
                            } if *texture_com_id == texture => Some(*y0),
                            _ => None,
                        })
                        .collect();
                    let expected: Vec<_> = row
                        .map(|row| ((65. + row as f64 * 27. - offset) * scale) as f32)
                        .into_iter()
                        .collect();
                    assert_eq!(ys, expected, "brush {texture} at {width}x{height}");
                }
                let details: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::TextAt { s, .. } if s.starts_with("Equipment detail ") => {
                            Some(s.clone())
                        }
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = row
                    .map(|row| {
                        format!(
                            "Equipment detail {}",
                            h.bridge.inventory_item(2, category, row)
                        )
                    })
                    .into_iter()
                    .collect();
                assert_eq!(details, expected);
                assert!(matches!(
                    h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                    Data::Float(value) if (value-offset).abs()<0.001
                ));
            };
            let open_discard = || {
                h.key(51);
                h.key(42);
                h.key(51);
                assert_eq!(h.action_mode(), 2);
            };
            h.frame(ui.clone(), 0., 0., false);
            click(750., 245.);
            for _ in 0..5 {
                h.key(42);
            }
            recorder.set_mouse_wheel(-0.5);
            h.frame(ui.clone(), ox + 410. * scale, 90. * scale, false);
            recorder.set_mouse_wheel(0.);
            h.frame(ui.clone(), ox + 410. * scale, 90. * scale, true);
            h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
            let discarded = h.bridge.inventory_item(2, 0, 3);
            let count = h.bridge.inventory_count(2, 0);
            open_discard();
            assert_rows(0, Some(3), Some(3), 58.45);
            click(453.5, 320.);
            assert_eq!(h.action_mode(), 0);
            assert_rows(0, Some(3), Some(3), 58.45);
            h.key(51);
            h.state.borrow_mut().state_mut().grant_menu(2, false);
            click(328.5, 320.);
            assert_eq!(h.action_mode(), 3);
            h.state.borrow_mut().state_mut().grant_menu(2, true);
            click(393.5, 320.);
            assert_eq!(h.action_mode(), -1);
            assert_rows(0, Some(3), Some(3), 58.45);
            assert!(matches!(
                h.host
                    .call_returning_data("tick", vec![h.menu.clone()])
                    .unwrap(),
                Data::Int(5)
            ));
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            open_discard();
            click(328.5, 320.);
            assert_eq!(h.action_mode(), -1);
            expected.discard_item(discarded, &custom).unwrap();
            assert_eq!(h.bridge.item_quantity(discarded), stock - 1);
            assert_eq!(
                h.bridge.inventory_count(2, 0),
                count - i32::from(stock == 1)
            );
            assert_rows(0, Some(0), None, 0.);
            assert!(matches!(
                h.host
                    .call_returning_data("tick", vec![h.menu.clone()])
                    .unwrap(),
                Data::Int(0)
            ));
            h.key(42);
            assert_rows(0, Some(1), None, 0.);
            click(750., 300.);
            assert_rows(1, Some(0), None, 0.);
            for remaining in [1, 0] {
                open_discard();
                click(328.5, 320.);
                assert_eq!(h.action_mode(), -1);
                expected.discard_item(3558, &custom).unwrap();
                assert_eq!(h.bridge.item_quantity(3558), remaining);
                assert_rows(1, (remaining > 0).then_some(0), None, 0.);
                assert_eq!(h.bridge.inventory_count(2, 1), i32::from(remaining > 0));
            }
            h.key(51);
            assert_eq!(h.action_mode(), -1);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
        }
    }
}

#[test]
fn discard_requires_a_checkmark_and_removes_a_property_stack_but_one_equipment_copy() {
    let h = Harness::new();
    h.key(38);
    h.key(28);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 410., 70.);
    h.click(&ui, 440., 115.);
    assert_eq!(h.action_mode(), 2);
    h.frame(ui.clone(), 0., 0., false);
    assert!(recorder.calls.borrow().iter().any(|call| {
        matches!(call, UiCall::TextAt { s, r, g, b, .. }
            if s == "确定要丢弃所有" && *r == 1. && *g == 1. && *b == 1.)
    }));
    assert!(recorder.calls.borrow().iter().any(|call| {
        matches!(call, UiCall::TextAt { s, r, g, b, .. }
            if s == "Item 3000" && *r == 1. && (*g-187./255.).abs() < 0.0001 && *b == 0.)
    }));
    h.key(0);
    h.key(44);
    h.key(29);
    h.click(&ui, 775., 575.);
    assert_eq!(h.bridge.item_quantity(3000), 2);
    assert_eq!(h.bridge.active_tab(), 1);
    h.click(&ui, 263.5 + 190., 320.);
    assert_eq!(h.action_mode(), 0);
    h.click(&ui, 440., 115.);
    h.click(&ui, 263.5 + 65., 320.);
    assert_eq!(h.bridge.item_quantity(3000), 0);
    assert_eq!(h.bridge.item_quantity(3001), 2);
    assert!(
        !h.state
            .borrow()
            .state()
            .recent_inventory_ids(false)
            .contains(&3000)
    );
    assert_eq!(h.action_mode(), -1);

    h.click(&ui, 410., 70.);
    h.click(&ui, 440., 115.);
    h.state.borrow_mut().state_mut().grant_menu(1, false);
    h.click(&ui, 263.5 + 65., 320.);
    assert_eq!(h.action_mode(), 3);
    assert_eq!(
        h.bridge.item_quantity(3001),
        2,
        "confirmation must recheck live permissions"
    );
    h.state.borrow_mut().state_mut().grant_menu(1, true);
    h.click(&ui, 263.5 + 130., 320.);
    assert_eq!(h.action_mode(), -1);

    h.key(29);
    h.state.borrow_mut().state_mut().add_equipment(3502, 2);
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 410., 70.);
    h.click(&ui, 440., 115.);
    h.click(&ui, 263.5 + 65., 320.);
    assert_eq!(h.bridge.item_quantity(3502), 2);
    assert_eq!(h.bridge.equipped_item(0, 0), 3501);
}

#[test]
fn equipped_name_unequip_restores_scroll_and_hover_index_without_retaining_selection() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for (category, populated, duplicate) in [
            (1, true, false),
            (1, true, true),
            (0, true, false),
            (1, false, false),
            (4, false, false),
        ] {
            let mut custom = catalog();
            let definitions = Rc::get_mut(&mut custom).unwrap();
            if populated {
                let (first, last, template) = if category == 1 {
                    (3559, 3574, 3558)
                } else {
                    (3503, 3519, 3502)
                };
                for id in first..last {
                    let mut item = definitions.equipment[&template].clone();
                    item.id = id;
                    item.name = format!("Equipment {id}");
                    definitions.equipment.insert(id, item);
                }
            }
            for item in definitions.equipment.values_mut() {
                item.description = format!("Equipment detail {}", item.id);
            }
            let h = Harness::with_catalog("OpenPAL4", custom.clone());
            {
                let mut session = h.state.borrow_mut();
                session
                    .state_mut()
                    .add_player_equip(0, 3558, &custom)
                    .unwrap();
                if populated {
                    let (first, last) = if category == 1 {
                        (3559, 3574)
                    } else {
                        (3503, 3519)
                    };
                    for id in first..last {
                        session.state_mut().add_equipment(id, 1);
                    }
                }
                if duplicate {
                    session.state_mut().add_equipment(3558, 2);
                }
            }
            h.host
                .call_void("record_row_art", vec![h.menu.clone()])
                .unwrap();
            h.key(38);
            h.key(29);
            let mut expected = h.state.borrow().state().clone();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let click = |x, y| h.click(&ui, ox + x * scale, y * scale);
            let assert_browsing = |row: Option<i32>, marked: Option<i32>, offset: f64| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
                let calls = recorder.calls.borrow();
                for (texture, row) in [(9001, marked), (9002, row)] {
                    let ys: Vec<_> = calls
                        .iter()
                        .filter_map(|call| match call {
                            UiCall::ImageRect {
                                texture_com_id, y0, ..
                            } if *texture_com_id == texture => Some(*y0),
                            _ => None,
                        })
                        .collect();
                    let expected: Vec<_> = row
                        .map(|row| ((65. + row as f64 * 27. - offset) * scale) as f32)
                        .into_iter()
                        .collect();
                    assert_eq!(
                        ys, expected,
                        "brush {texture} at {width}x{height}, category {category}"
                    );
                }
                let details: Vec<_> = calls
                    .iter()
                    .filter_map(|call| match call {
                        UiCall::TextAt { s, .. } if s.starts_with("Equipment detail ") => {
                            Some(s.clone())
                        }
                        _ => None,
                    })
                    .collect();
                let expected: Vec<_> = row
                    .map(|row| {
                        format!(
                            "Equipment detail {}",
                            h.bridge.inventory_item(2, category, row)
                        )
                    })
                    .into_iter()
                    .collect();
                assert_eq!(details, expected);
                assert!(matches!(
                    h.host.call_returning_data("scroll", vec![h.menu.clone()]).unwrap(),
                    Data::Float(value) if (value-offset).abs()<0.001
                ));
                let preview = row.map_or_else(
                    || h.bridge.equipped_item(0, 0),
                    |row| h.bridge.inventory_item(2, category, row),
                );
                assert!(matches!(
                    h.host.call_returning_data("preview_item", vec![h.menu.clone()]).unwrap(),
                    Data::Int(value) if value == i64::from(preview)
                ));
            };
            h.frame(ui.clone(), 0., 0., false);
            click(
                750.,
                match category {
                    0 => 245.,
                    1 => 300.,
                    _ => 476.,
                },
            );
            let offset = if populated { 58.45 } else { 0. };
            if populated {
                for _ in 0..5 {
                    h.key(42);
                }
                recorder.set_mouse_wheel(-0.5);
                h.frame(ui.clone(), ox + 410. * scale, 90. * scale, false);
                recorder.set_mouse_wheel(0.);
                h.frame(ui.clone(), ox + 410. * scale, 90. * scale, true);
                h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
            }
            let previous = populated.then_some(3);
            let previous_item = h.bridge.inventory_item(2, category, 3);
            let count = h.bridge.inventory_count(2, category);
            h.frame(ui.clone(), ox + 560. * scale, 413. * scale, true);
            h.frame(ui.clone(), ox + 200. * scale, 400. * scale, false);
            assert_browsing(previous, previous, offset);
            click(420., 413.);
            assert_browsing(previous, previous, offset);
            h.state.borrow_mut().state_mut().grant_menu(2, false);
            click(560., 413.);
            h.state.borrow_mut().state_mut().grant_menu(2, true);
            assert_browsing(previous, previous, offset);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            h.frame(ui.clone(), ox + 560. * scale, 413. * scale, true);
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), ox + 560. * scale, 413. * scale, false);
            expected.unequip_to_inventory(0, 1, &custom).unwrap();
            let row = if populated {
                Some(3)
            } else {
                (category == 1).then_some(0)
            };
            let details: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, .. } if s.starts_with("Equipment detail ") => {
                        Some(s.clone())
                    }
                    _ => None,
                })
                .collect();
            let expected_details: Vec<_> = row
                .map(|row| {
                    format!(
                        "Equipment detail {}",
                        h.bridge.inventory_item(2, category, row)
                    )
                })
                .into_iter()
                .collect();
            assert_eq!(
                details, expected_details,
                "restore before painting the completed-click frame"
            );
            assert_browsing(row, None, offset);
            assert_eq!(h.bridge.equipped_item(0, 1), 0);
            assert_eq!(h.bridge.item_quantity(3558), if duplicate { 3 } else { 1 });
            assert_eq!(
                h.bridge.inventory_count(2, category),
                count + i32::from(category == 1 && !duplicate)
            );
            assert!(matches!(
                h.host.call_returning_data("tick", vec![h.menu.clone()]).unwrap(),
                Data::Int(value) if value == i64::from(row.unwrap_or(0))
            ));
            if populated {
                let current_item = h.bridge.inventory_item(2, category, 3);
                assert_eq!(
                    current_item,
                    previous_item - i32::from(category == 1 && !duplicate)
                );
                h.key(42);
                assert_browsing(Some(4), None, offset);
            }
            click(560., 413.);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
        }
    }
}

#[test]
fn equipment_popup_and_name_click_transfer_copies_without_creating_new_grants() {
    let h = Harness::new();
    h.state.borrow_mut().state_mut().add_equipment(3558, 2);
    h.key(38);
    h.key(29);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());
    h.frame(ui.clone(), 0., 0., false);
    let snapshot = || {
        let mut state = serde_json::to_value(h.state.borrow().state()).unwrap();
        let ranges: BTreeMap<i32, Vec<std::ops::RangeInclusive<u64>>> = serde_json::from_value(
            state
                .as_object_mut()
                .unwrap()
                .remove("backpack_equipment")
                .unwrap(),
        )
        .unwrap();
        // Returning a handle can split its serialized range without changing the backpack.
        let handles: BTreeMap<_, _> = ranges
            .into_iter()
            .map(|(id, ranges)| {
                let mut handles: Vec<_> = ranges.into_iter().flatten().collect();
                handles.sort_unstable();
                (id, handles)
            })
            .collect();
        (state, handles)
    };
    let before = snapshot();
    h.click(&ui, 750., 300.);
    h.click(&ui, 410., 70.);
    h.click(&ui, 440., 85.);
    assert_eq!(h.bridge.equipped_item(0, 1), 3558);
    assert_eq!(h.bridge.item_quantity(3558), 1);
    h.click(&ui, 560., 413.);
    assert_eq!(h.bridge.equipped_item(0, 1), 0);
    assert_eq!(snapshot(), before);
    h.click(&ui, 420., 413.);
    assert_eq!(
        h.bridge.equipped_item(0, 0),
        3501,
        "weapons cannot be unequipped"
    );
    assert!(!h.bridge.unequip(-1, 1));
    assert!(!h.bridge.unequip(1, 1));
    assert!(!h.bridge.unequip(0, 6));
}

#[test]
fn inventory_actions_recheck_permissions_stock_and_target_eligibility() {
    let h = Harness::new();
    let catalog = h.state.borrow().catalog();
    for id in [3067, 3300, 3301] {
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(id, 1, &catalog)
            .unwrap();
    }
    assert!(!h.bridge.can_discard(3000));
    assert!(h.bridge.open(1));
    assert!(h.bridge.can_target(0, 3000));
    assert!(!h.bridge.can_target(-1, 3000));
    assert!(!h.bridge.can_target(4, 3000));
    assert!(!h.bridge.can_target(1, 3000));
    assert!(
        !h.bridge.can_target(0, 3001),
        "unsupported effects stay disabled"
    );
    for id in [3067, 3300, 3301] {
        assert!(!h.bridge.discard(id));
    }
    h.state.borrow_mut().state_mut().player_mut(0).hp = 210;
    assert!(
        h.bridge.can_target(0, 3000),
        "full HP does not hide a native target"
    );
    assert!(!h.bridge.use_item(0, 3000));
    assert_eq!(h.bridge.item_quantity(3000), 2);
    h.state.borrow_mut().state_mut().player_mut(0).hp = 0;
    assert!(!h.bridge.can_target(0, 3000));
    h.state.borrow_mut().state_mut().grant_menu(1, false);
    assert!(!h.bridge.discard(3000));
    assert!(!h.bridge.can_target(0, 3000));
    h.state.borrow_mut().state_mut().grant_menu(1, true);
    h.bridge.inner::<Pal4MenuState>().set_available(false);
    assert!(!h.bridge.discard(3000));
    h.bridge.inner::<Pal4MenuState>().set_available(true);
    assert!(h.bridge.discard(3000));
    assert!(
        !h.bridge.discard(3000),
        "a stale item cannot be discarded twice"
    );
    assert!(h.bridge.open(2));
    assert!(
        !h.bridge.discard(3100),
        "item actions must match the active tab"
    );
    assert!(h.bridge.equip(0, 3502));
    assert!(
        !h.bridge.discard(3502),
        "an equipped copy is not backpack stock"
    );
    h.state.borrow_mut().state_mut().grant_menu(2, false);
    assert!(!h.bridge.unequip(0, 1));
}

#[test]
fn new_equipment_preserves_oldest_compatible_ties_and_newest_incompatible_rows() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for (id, limits) in [
            (3700, [3, 0, 0, 0]),
            (3701, [3, 2, 0, 0]),
            (3702, [0, 2, 0, 0]),
            (3703, [7, 0, 0, 0]),
            (3704, [7, 5, 0, 0]),
            (3705, [0, 5, 0, 0]),
        ] {
            let mut item = definitions.equipment[&3501].clone();
            item.id = id;
            item.name = format!("TieGear {id}");
            item.level_limits = limits;
            definitions.equipment.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom);
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().remove_equipment(3502, 1);
            session.state_mut().set_in_team(1, true);
            session.state_mut().player_mut(0).level = 4;
            session.state_mut().player_mut(1).level = 3;
            for id in [3704, 3702, 3701, 3705, 3703, 3700] {
                session.state_mut().add_equipment(id, 1);
            }
        }
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let recent = h.state.borrow().state().recent_inventory_ids(true);
        assert_eq!(recent, [3700, 3703, 3705, 3701, 3702, 3704]);
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        for (role, expected, normal) in [
            (
                0,
                [3701, 3700, 3704, 3703, 3705, 3702],
                [3701, 3700, 3704, 3703, 3702, 3705],
            ),
            (
                1,
                [3702, 3701, 3704, 3705, 3700, 3703],
                [3702, 3701, 3704, 3705, 3703, 3700],
            ),
        ] {
            if role == 1 {
                h.click(&ui, ox + 665. * scale, 15. * scale);
            }
            assert_eq!(
                (0..6)
                    .map(|row| h.bridge.equipment_item(role, -1, row))
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                (0..6)
                    .map(|row| h.bridge.equipment_item(role, 0, row))
                    .collect::<Vec<_>>(),
                normal,
                "normal category preserves oldest-first bag order for both compatible ties and incompatible rows"
            );
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let names: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, y, .. }
                        if s.starts_with("TieGear ")
                            && *y >= (63. * scale) as f32
                            && *y < (168. * scale) as f32 =>
                    {
                        Some(s.clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                names,
                expected[..4]
                    .iter()
                    .map(|id| format!("TieGear {id}"))
                    .collect::<Vec<_>>()
            );
            let preview = h
                .host
                .call_returning_data("preview_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(preview, Data::Int(id) if id == expected[0] as i64));
            h.key(51);
            let action = h
                .host
                .call_returning_data("action_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(action, Data::Int(id) if id == expected[0] as i64));
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
            h.click(&ui, ox + 410. * scale, 100. * scale);
            let action = h
                .host
                .call_returning_data("action_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(action, Data::Int(id) if id == expected[1] as i64));
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
        }
        assert_eq!(
            (0..6)
                .map(|row| h.bridge.inventory_item(2, -1, row))
                .collect::<Vec<_>>(),
            recent
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
        h.click(&ui, ox + 390. * scale, 15. * scale);
        h.key(0);
        assert_eq!(h.bridge.equipped_item(0, 0), 3701);
        assert_eq!(h.bridge.item_quantity(3701), 0);
        assert_eq!(h.bridge.item_quantity(3700), 1);
    }
}

#[test]
fn role_state_window_tracks_active_leader_and_hover_highlights() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        h.state.borrow_mut().state_mut().set_in_team(1, true);
        h.host
            .call_void("record_status_role_art", vec![h.menu.clone()])
            .unwrap();
        h.key(38);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());

        let drawn = |x: f64, y: f64| -> Vec<(i32, i32)> {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), ox + x * scale, y * scale, false);
            recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::ImageRect {
                        texture_com_id, x0, ..
                    } if (9300..9322).contains(texture_com_id) => {
                        Some((*texture_com_id, x0.round() as i32))
                    }
                    _ => None,
                })
                .collect()
        };

        let x_baise1 = (ox + 65. * scale).round() as i32;
        let x_baise2 = (ox + 221. * scale).round() as i32;
        let x_name1 = (ox + 88. * scale).round() as i32;
        let x_name2 = (ox + 244. * scale).round() as i32;

        // status_names is laid out as state * 4 + role:
        // state 0 (idle): 9310..9313, state 1 (hover): 9314..9317, state 2 (leader): 9318..9321.
        assert_eq!(h.bridge.leader(), 0);
        assert_eq!(
            drawn(600., 300.),
            vec![(9301, x_baise1), (9318, x_name1), (9311, x_name2)],
            "idle status highlights at {width}x{height}"
        );

        assert_eq!(
            drawn(280., 180.),
            vec![
                (9301, x_baise1),
                (9318, x_name1),
                (9300, x_baise2),
                (9315, x_name2),
            ],
            "hovered role 1 highlights at {width}x{height}"
        );

        h.click(&ui, ox + 280. * scale, 180. * scale);
        assert_eq!(h.bridge.leader(), 1);
        assert_eq!(
            drawn(600., 300.),
            vec![(9310, x_name1), (9301, x_baise2), (9319, x_name2)],
            "switched leader highlights at {width}x{height}"
        );

        assert_eq!(
            drawn(120., 180.),
            vec![
                (9300, x_baise1),
                (9314, x_name1),
                (9301, x_baise2),
                (9319, x_name2),
            ],
            "hovered role 0 highlights at {width}x{height}"
        );
    }
}

#[test]
fn minimap_hud_m_key_toggles_visibility_only_when_hud_available() {
    let h = Harness::new();
    h.host
        .call_void("record_minimap_hud_art", vec![h.menu.clone()])
        .unwrap();
    let is_visible = || {
        matches!(
            h.host
                .call_returning_data("minimap_visible", vec![h.menu.clone()])
                .unwrap(),
            Data::Int(1)
        )
    };
    assert!(is_visible());
    // Key::M == 13 toggles minimap while adventure HUD is active and available.
    h.key(13);
    assert!(!is_visible());
    h.key(13);
    assert!(is_visible());
    // When menu host is unavailable (e.g. cutscene/script), M must not toggle.
    h.bridge.inner::<Pal4MenuState>().set_available(false);
    h.key(13);
    assert!(is_visible());
    h.bridge.inner::<Pal4MenuState>().set_available(true);
    // When a menu tab is open, M must not toggle the adventure minimap.
    h.key(38);
    h.key(13);
    assert!(is_visible());
}

#[test]
fn minimap_btn_skill_updates_icon_per_active_leader() {
    let h = Harness::new();
    for role in 0..4 {
        h.state.borrow_mut().state_mut().set_in_team(role, true);
    }
    h.bridge.inner::<Pal4MenuState>().set_available(true);

    // Verify native pal4_dump.exe (0x47b04c..0x47c0a3) mapping:
    // role 0 (Tianhe) -> 1, role 1 (Lingsha) -> 2,
    // role 2 (Mengli) -> 4, role 3 (Ziying) -> 3.
    let expected = [
        (0usize, "dituanniuxiangzi1", "dituanniuxiangzi1_2"),
        (1usize, "dituanniuxiangzi2", "dituanniuxiangzi2_2"),
        (2usize, "dituanniuxiangzi4", "dituanniuxiangzi4_2"),
        (3usize, "dituanniuxiangzi3", "dituanniuxiangzi3_2"),
    ];
    for (role, normal, hover) in expected {
        h.minimap_skill_images.borrow_mut().clear();
        h.state.borrow_mut().state_mut().set_leader(role);
        h.host
            .call_void("prepare_minimap_for_test", vec![h.menu.clone()])
            .unwrap();
        assert_eq!(
            *h.minimap_skill_images.borrow(),
            vec![
                (0, "zhujiemian0".to_string(), normal.to_string()),
                (1, "zhujiemian0".to_string(), hover.to_string()),
                (2, "zhujiemian0".to_string(), normal.to_string()),
            ],
            "BtnSkill icon mismatch for leader role {role}"
        );
        // Repeated call with same leader must not re-push redundant image updates.
        h.minimap_skill_images.borrow_mut().clear();
        h.host
            .call_void("prepare_minimap_for_test", vec![h.menu.clone()])
            .unwrap();
        assert!(h.minimap_skill_images.borrow().is_empty());
    }
}

#[test]
fn new_equipment_orders_compatible_levels_without_rewriting_acquisition_history() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for (id, limits) in [
            (3700, [8, 2, 0, 0]),
            (3701, [0, 6, 0, 0]),
            (3702, [3, 0, 0, 0]),
            (3703, [1, 9, 0, 0]),
            (3704, [6, 1, 0, 0]),
            (3705, [0, 0, 0, 0]),
        ] {
            let mut item = definitions.equipment[&3501].clone();
            item.id = id;
            item.name = format!("NewOrder {id}");
            item.level_limits = limits;
            definitions.equipment.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom);
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().remove_equipment(3502, 1);
            session.state_mut().set_in_team(1, true);
            session.state_mut().player_mut(0).level = 4;
            session.state_mut().player_mut(1).level = 7;
            for id in 3700..=3705 {
                session.state_mut().add_equipment(id, 1);
            }
        }
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let recent = h.state.borrow().state().recent_inventory_ids(true);
        assert_eq!(recent, [3705, 3704, 3703, 3702, 3701, 3700]);
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        for (role, expected) in [
            (0, vec![3703, 3702, 3704, 3700, 3705, 3701]),
            (1, vec![3704, 3700, 3701, 3703, 3705, 3702]),
        ] {
            if role == 1 {
                h.click(&ui, ox + 665. * scale, 15. * scale);
            }
            assert_eq!(
                (0..h.bridge.inventory_count(2, -1))
                    .map(|row| h.bridge.equipment_item(role, -1, row))
                    .collect::<Vec<_>>(),
                expected
            );
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let names: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, y, .. }
                        if s.starts_with("NewOrder ")
                            && *y >= (63. * scale) as f32
                            && *y < (168. * scale) as f32 =>
                    {
                        Some(s.clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                names,
                expected
                    .iter()
                    .take(4)
                    .map(|id| format!("NewOrder {id}"))
                    .collect::<Vec<_>>()
            );
            let preview = h
                .host
                .call_returning_data("preview_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(preview, Data::Int(id) if id == expected[0] as i64));
            h.key(51);
            let action = h
                .host
                .call_returning_data("action_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(action, Data::Int(id) if id == expected[0] as i64));
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
            h.click(&ui, ox + 410. * scale, 100. * scale);
            let action = h
                .host
                .call_returning_data("action_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(action, Data::Int(id) if id == expected[1] as i64));
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
        }
        assert_eq!(
            (0..h.bridge.inventory_count(2, -1))
                .map(|row| h.bridge.inventory_item(2, -1, row))
                .collect::<Vec<_>>(),
            recent
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
        h.click(&ui, ox + 390. * scale, 15. * scale);
        h.key(0);
        assert_eq!(h.bridge.equipped_item(0, 0), 3703);
        assert_eq!(h.bridge.item_quantity(3703), 0);
        assert_eq!(h.bridge.item_quantity(3704), 1);
    }
}

#[test]
fn equipment_categories_order_role_requirements_and_keep_paint_preview_and_actions_consistent() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for (id, limits, kind) in [
            (3700, [8, 2, 0, 0], EquipmentType::Sword),
            (3701, [0, 6, 0, 0], EquipmentType::Sword),
            (3702, [3, 0, 0, 0], EquipmentType::Sword),
            (3703, [1, 9, 0, 0], EquipmentType::Sword),
            (3704, [6, 1, 0, 0], EquipmentType::Sword),
            (3706, [5, 2, 0, 0], EquipmentType::Head),
            (3707, [2, 1, 0, 0], EquipmentType::Head),
        ] {
            let mut item = definitions.equipment[&3501].clone();
            item.id = id;
            item.name = format!("OrderGear {id}");
            item.level_limits = limits;
            item.kind = kind;
            definitions.equipment.insert(id, item);
        }
        let h = Harness::with_catalog("OpenPAL4", custom);
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().remove_equipment(3502, 1);
            session.state_mut().set_in_team(1, true);
            session.state_mut().player_mut(0).level = 4;
            session.state_mut().player_mut(1).level = 7;
            for id in [3700, 3701, 3702, 3703, 3704, 3706, 3707] {
                session.state_mut().add_equipment(id, 1);
            }
        }
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let recent: Vec<_> = (0..h.bridge.inventory_count(2, -1))
            .map(|row| h.bridge.inventory_item(2, -1, row))
            .collect();
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 245. * scale);
        for (role, expected) in [
            (0, vec![3703, 3702, 3704, 3700, 3701]),
            (1, vec![3704, 3700, 3701, 3703, 3702]),
        ] {
            assert_eq!(
                (0..h.bridge.inventory_count(2, 0))
                    .map(|row| h.bridge.equipment_item(role, 0, row))
                    .collect::<Vec<_>>(),
                expected
            );
            if role == 1 {
                h.click(&ui, ox + 665. * scale, 15. * scale);
            }
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let names: Vec<_> = recorder
                .calls
                .borrow()
                .iter()
                .filter_map(|call| match call {
                    UiCall::TextAt { s, y, .. }
                        if s.starts_with("OrderGear ")
                            && *y >= (63. * scale) as f32
                            && *y < (168. * scale) as f32 =>
                    {
                        Some(s.clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                names,
                expected
                    .iter()
                    .take(4)
                    .map(|id| format!("OrderGear {id}"))
                    .collect::<Vec<_>>(),
                "role {role}: compatible levels ascend before incompatible equipment"
            );
            let preview = h
                .host
                .call_returning_data("preview_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(preview, Data::Int(id) if id == expected[0] as i64));
            h.key(51);
            let action = h
                .host
                .call_returning_data("action_item", vec![h.menu.clone()])
                .unwrap();
            assert!(matches!(action, Data::Int(id) if id == expected[0] as i64));
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
            h.click(&ui, ox + 410. * scale, 100. * scale);
            let action = h
                .host
                .call_returning_data("action_item", vec![h.menu.clone()])
                .unwrap();
            assert!(
                matches!(action, Data::Int(id) if id == expected[1] as i64),
                "role {role}: second displayed row must open its own action, got {action:?}"
            );
            h.key(38);
            h.frame(ui.clone(), 0., 0., false);
        }
        assert_eq!(
            (0..h.bridge.inventory_count(2, -1))
                .map(|row| h.bridge.inventory_item(2, -1, row))
                .collect::<Vec<_>>(),
            recent
        );
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
        for (role, category, row) in [(-1, 0, 0), (4, 0, 0), (0, 0, -1), (0, 0, 5), (0, 3, 0)] {
            assert_eq!(h.bridge.equipment_item(role, category, row), 0);
        }
        h.click(&ui, ox + 750. * scale, 300. * scale);
        h.key(0);
        assert_eq!(h.bridge.equipped_item(1, 1), 3707);
        assert_eq!(h.bridge.item_quantity(3707), 0);
        assert_eq!(h.bridge.item_quantity(3706), 1);
        assert_eq!(h.bridge.equipped_item(0, 0), 3501);
    }
}

#[test]
fn inventory_columns_and_colors_follow_equipment_role_requirements_not_selection_or_stock() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        for (role, level) in [(0, 1), (0, 4), (1, 99), (3, 5)] {
            let mut custom = catalog();
            let definitions = Rc::get_mut(&mut custom).unwrap();
            definitions.equipment.get_mut(&3501).unwrap().level_limits = [1, 0, 0, 2];
            definitions.equipment.get_mut(&3502).unwrap().level_limits = [4, 0, 0, 7];
            let h = Harness::with_catalog("OpenPAL4", custom.clone());
            {
                let mut session = h.state.borrow_mut();
                for member in 0..4 {
                    session.state_mut().set_in_team(member, member == role);
                }
                session.state_mut().player_mut(role).level = level;
                session.state_mut().add_equipment(3501, 2);
                session.state_mut().add_equipment(3502, 2);
            }
            h.key(38);
            h.key(29);
            assert_eq!(h.bridge.inventory_count(2, -1), 2);
            let before = serde_json::to_value(h.state.borrow().state()).unwrap();
            let (recorder, ui) = RecordingUiHost::create();
            recorder.set_display_size(width, height);
            let id = h.host.intern(ui);
            let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
            h.host.root(ui.clone());
            let draw = |tab, x, y| {
                recorder.calls.borrow_mut().clear();
                h.frame(ui.clone(), ox + x * scale, y * scale, false);
                let calls = recorder.calls.borrow();
                for row in 0..h.bridge.inventory_count(tab, -1) {
                    let item = if tab == 2 {
                        h.bridge.equipment_item(role as i32, -1, row)
                    } else {
                        h.bridge.inventory_item(tab, -1, row)
                    };
                    let requirement = if tab == 2 {
                        custom.equipment[&item].level_limits[role]
                    } else {
                        0
                    };
                    let gray = if tab == 2 && (requirement <= 0 || level < requirement) {
                        0.5
                    } else {
                        0.
                    };
                    let value = if tab == 1 {
                        h.bridge.item_quantity(item).to_string()
                    } else if requirement > 0 {
                        requirement.to_string()
                    } else {
                        "--".into()
                    };
                    let name_x: f64 = if tab == 1 { 386. } else { 388. };
                    let first_width: f64 = (if tab == 1 { 153. } else { 182.4 }) * scale;
                    for (text, x) in [
                        (h.bridge.item_name(item).to_owned(), name_x),
                        (value, name_x + (first_width + 0.5).trunc() / scale),
                    ] {
                        assert!(
                            calls.iter().any(|call| matches!(
                                call, UiCall::TextAt { s, x: actual_x, y: actual_y, r, g, b, .. }
                                if s == &text && *actual_x == (ox+x*scale) as f32
                                    && *actual_y == ((71.+row as f64*27.)*scale) as f32
                                    && (*r,*g,*b) == (gray,gray,gray)
                            )),
                            "tab {tab} role {role} level {level} row {row}: {text} must use gray {gray}"
                        );
                    }
                }
            };
            draw(2, 0., 0.);
            draw(2, 410., 100.);
            h.key(42);
            draw(2, 410., 100.);
            h.click(&ui, ox + 410. * scale, 100. * scale);
            draw(2, 500., 70.);
            assert_eq!(h.action_mode(), 0, "disabled rows still allow item actions");
            h.key(38);
            h.key(28);
            draw(1, 0., 0.);
            h.key(42);
            draw(1, 410., 75.);
            assert_eq!(
                serde_json::to_value(h.state.borrow().state()).unwrap(),
                before
            );
        }
    }
}

#[test]
fn property_use_cache_promotes_once_after_target_use_and_survives_restore() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3003, 3, &catalog())
            .unwrap();
        {
            let mut session = h.state.borrow_mut();
            for id in [3001, 3000] {
                session
                    .state_mut()
                    .add_property(id, -2, &catalog())
                    .unwrap();
                session.state_mut().add_property(id, 2, &catalog()).unwrap();
            }
        }
        h.key(38);
        h.key(28);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 245. * scale);
        let original = serde_json::to_value(h.state.borrow().state()).unwrap();
        h.key(42);
        h.key(42);
        h.key(51);
        h.key(51);
        assert_eq!(h.action_mode(), 1);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            original
        );
        h.key(51);
        assert_eq!(h.bridge.item_quantity(3003), 2);
        let mut expected = h.state.borrow().state().clone();
        assert_eq!(expected.cached_property(0), 3003);
        let rows: Vec<_> = (0..h.bridge.inventory_count(1, 0))
            .map(|index| h.bridge.inventory_item(1, 0, index))
            .collect();
        assert_eq!(rows, [3003, 3000, 3001]);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(recorder.calls.borrow().iter().any(|call| matches!(
            call, UiCall::TextAt { s, x, y, .. }
            if s == "Item 3003" && (*x as f64-(ox+386.*scale)).abs()<0.001
                && (*y as f64-71.*scale).abs()<0.001
        )));
        h.key(38);
        h.key(38);
        let saved = serde_json::to_value(h.state.borrow().state()).unwrap();
        let restored = serde_json::from_value(saved.clone()).unwrap();
        let mut session = Pal4Session::from_state(restored);
        session.install_catalog(catalog()).unwrap();
        session.set_menu_host_available(true);
        *h.state.borrow_mut() = session;
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            saved
        );
        assert_eq!(h.bridge.inventory_item(1, 0, 0), 3003);
        assert_eq!(h.bridge.inventory_item(1, -1, 0), 3000);
        assert!(h.bridge.open(1));
        assert!(!h.bridge.use_item_in_category(0, 3001, 0));
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            saved
        );
        assert!(h.bridge.discard(3003));
        expected.discard_item(3003, &catalog()).unwrap();
        assert_eq!(h.bridge.inventory_item(1, 0, 0), 3000);
        assert_eq!(h.state.borrow().state().cached_property(0), 0);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3003, 1, &catalog())
            .unwrap();
        assert_eq!(h.bridge.inventory_item(1, 0, 0), 3003);
        assert_eq!(h.state.borrow().state().cached_property(0), 0);
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3013, 1, &catalog())
            .unwrap();
        assert_eq!(h.bridge.inventory_item(1, 0, 0), 3013);
    }
}

#[test]
fn property_base_order_is_full_first_acquisition_order_not_new_recency() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        {
            let mut session = h.state.borrow_mut();
            for id in [3120, 3125, 3121, 3126, 3122, 3127, 3123, 3124] {
                session.state_mut().add_property(id, 2, &catalog()).unwrap();
            }
            session
                .state_mut()
                .add_property(3120, 1, &catalog())
                .unwrap();
        }
        let rows = |category| {
            (0..h.bridge.inventory_count(1, category))
                .map(|index| h.bridge.inventory_item(1, category, index))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(3),
            [3124, 3123, 3127, 3122, 3126, 3121, 3125, 3120, 3100]
        );
        assert_eq!(rows(-1), [3120, 3124, 3123, 3127, 3122, 3126]);
        h.key(38);
        h.key(28);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 410. * scale);
        recorder.calls.borrow_mut().clear();
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        h.frame(ui.clone(), 0., 0., false);
        for (row, id) in [3124, 3123, 3127].into_iter().enumerate() {
            assert!(recorder.calls.borrow().iter().any(|call| matches!(
                call, UiCall::TextAt { s, x, y, .. }
                if s == &format!("Material {id}")
                    && (*x as f64-(ox+386.*scale)).abs()<0.001
                    && (*y as f64-((71.+row as f64*27.)*scale)).abs()<0.001
            )));
        }
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
        let restored = serde_json::from_value(before).unwrap();
        let mut session = Pal4Session::from_state(restored);
        session.install_catalog(catalog()).unwrap();
        session.set_menu_host_available(true);
        *h.state.borrow_mut() = session;
        assert_eq!(
            rows(3),
            [3124, 3123, 3127, 3122, 3126, 3121, 3125, 3120, 3100]
        );
        assert!(h.bridge.open(1));
        h.state
            .borrow_mut()
            .state_mut()
            .record_property_use(3, 3125);
        assert_eq!(
            rows(3),
            [3125, 3124, 3123, 3127, 3122, 3126, 3121, 3120, 3100]
        );
        assert!(h.bridge.discard(3125));
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3125, 1, &catalog())
            .unwrap();
        assert_eq!(h.state.borrow().state().cached_property(3), 0);
        assert_eq!(
            rows(3),
            [3125, 3124, 3123, 3127, 3122, 3126, 3121, 3120, 3100]
        );
    }
}

#[test]
fn portable_property_use_cache_changes_only_when_the_browser_hides() {
    let h = Harness::new();
    for id in [3120, 3121] {
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(id, 1, &catalog())
            .unwrap();
    }
    h.state
        .borrow_mut()
        .state_mut()
        .add_property(3182, 2, &catalog())
        .unwrap();
    assert!(h.bridge.open(1));
    assert!(h.bridge.use_item_in_category(0, 3182, 2));
    assert_eq!(h.state.borrow().state().cached_property(2), 0);
    let before_hide = h.state.borrow().state().clone();
    let restored = serde_json::from_value(serde_json::to_value(&before_hide).unwrap()).unwrap();
    h.bridge.close();
    assert_eq!(h.state.borrow().state().cached_property(2), 3182);
    assert_eq!(h.bridge.inventory_item(1, 2, 0), 3182);
    let mut session = Pal4Session::from_state(restored);
    session.install_catalog(catalog()).unwrap();
    session.set_menu_host_available(true);
    *h.state.borrow_mut() = session;
    assert_eq!(h.state.borrow().state().cached_property(2), 0);
    assert!(h.bridge.open(1));
    h.bridge.close();
    assert_eq!(h.state.borrow().state().cached_property(2), 0);
    assert!(h.bridge.open(1));
    assert!(h.bridge.use_item_in_category(0, 3182, 2));
    h.bridge.close();
    assert_eq!(h.state.borrow().state().cached_property(2), 0);
    assert_eq!(h.bridge.inventory_item(1, 2, 0), 0);
    assert!(
        !h.state
            .borrow()
            .state()
            .property_inventory_ids()
            .any(|id| id == 3182)
    );
    h.state
        .borrow_mut()
        .state_mut()
        .add_property(3122, 1, &catalog())
        .unwrap();
    let recent: Vec<_> = (0..h.bridge.inventory_count(1, -1))
        .map(|index| h.bridge.inventory_item(1, -1, index))
        .collect();
    assert_eq!(recent, [3122, 3121, 3120, 3000, 3001, 3100]);
    h.state
        .borrow_mut()
        .state_mut()
        .add_property(3182, 1, &catalog())
        .unwrap();
    assert_eq!(h.bridge.inventory_count(1, 2), 1);
}

#[test]
fn equipment_portrait_tint_follows_resolved_eligibility_and_retained_details() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        definitions.equipment.get_mut(&3502).unwrap().level_limits[0] = 2;
        let mut incompatible = definitions.equipment[&3501].clone();
        incompatible.id = 3500;
        incompatible.level_limits[0] = 0;
        definitions.equipment.insert(3500, incompatible);
        let h = Harness::with_catalog("OpenPAL4", custom.clone());
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().set_in_team(3, true);
            session.state_mut().add_equipment(3500, 1);
        }
        h.host
            .call_void("record_equipment_portraits", vec![h.menu.clone()])
            .unwrap();
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 245. * scale);
        let portrait = |role, ineligible, x, y| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), x, y, false);
            let calls = recorder.calls.borrow();
            let portraits: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    UiCall::TintedImageRect {
                        texture_com_id,
                        rect,
                        uv,
                        color,
                    } => Some((*texture_com_id, *rect, *uv, *color)),
                    _ => None,
                })
                .collect();
            assert_eq!(portraits.len(), 1, "{portraits:?}");
            let (texture, rect, uv, color) = portraits[0];
            assert_eq!(texture, 9100 + role);
            for (actual, expected) in rect.into_iter().zip([
                ox + 18. * scale,
                342. * scale,
                ox + 170. * scale,
                527. * scale,
            ]) {
                assert!((actual as f64 - expected).abs() < 0.001);
            }
            assert_eq!(uv, [0.125, 0.25, 0.75, 0.875]);
            assert_eq!(
                color,
                if ineligible {
                    [147. / 255., 185. / 255., 222. / 255., 1.]
                } else {
                    [1.; 4]
                }
            );
        };
        let original = serde_json::to_value(h.state.borrow().state()).unwrap();
        portrait(0, true, 0., 0.);
        h.key(42);
        portrait(0, true, 0., 0.);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            original
        );
        h.state.borrow_mut().state_mut().player_mut(0).level = 2;
        let mut expected = h.state.borrow().state().clone();
        let (x, y) = (ox + 410. * scale, 100. * scale);
        portrait(0, true, 0., 0.);
        h.key(40);
        portrait(0, false, 0., 0.);
        portrait(0, true, x, y);
        h.key(40);
        portrait(0, false, x, y);
        h.key(51);
        h.key(51);
        expected.equip_from_inventory(0, 3502, &custom).unwrap();
        assert_eq!(h.bridge.equipped_item(0, 0), 3502);
        assert_eq!(h.bridge.equipment_item(0, 0, 0), 3501);
        assert_eq!(h.bridge.equipment_item(0, 0, 1), 3500);
        portrait(0, false, x, y);
        h.key(42);
        portrait(0, true, x, y);
        h.key(17);
        portrait(3, false, x, y);
        h.key(17);
        portrait(0, false, x, y);
        h.key(42);
        portrait(0, true, x, y);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        portrait(0, false, 0., 0.);
        h.click(&ui, ox + 750. * scale, 245. * scale);
        portrait(0, false, 0., 0.);
        h.key(42);
        portrait(0, true, 0., 0.);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
}

#[test]
fn equipment_comparisons_use_native_signed_runs_and_retained_detail_lifecycle() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let definitions = Rc::get_mut(&mut custom).unwrap();
        for role in definitions.roles.values_mut() {
            role.stats.integers.extend([
                ("CA_TOUGHNESS".into(), 20),
                ("EFE_WATER".into(), 10),
                ("EFE_FIRE".into(), 11),
            ]);
        }
        for ((role, _), level) in &mut definitions.levels {
            level.stats = definitions.roles[role].stats.clone();
        }
        definitions
            .equipment
            .get_mut(&3501)
            .unwrap()
            .stats
            .integers
            .extend([
                ("CA_TOUGHNESS".into(), 8),
                ("EFE_WATER".into(), 5),
                ("EFE_FIRE".into(), 2),
            ]);
        let candidate = definitions.equipment.get_mut(&3502).unwrap();
        candidate.level_limits[0] = 2;
        candidate.stats.integers.extend([
            ("CA_PHYSICAL".into(), 20),
            ("CA_TOUGHNESS".into(), 3),
            ("EFE_WATER".into(), 1),
            ("EFE_FIRE".into(), 2),
        ]);
        let unowned = candidate.clone();
        let mut other = candidate.clone();
        other.id = 3503;
        other.stats.integers.insert("CA_PHYSICAL".into(), 5);
        definitions.equipment.insert(3503, other);
        definitions.equipment.insert(
            3504,
            EquipmentDefinition {
                id: 3504,
                ..unowned
            },
        );
        let h = Harness::with_catalog("OpenPAL4", custom.clone());
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().set_in_team(3, true);
            session
                .state_mut()
                .add_player_equip(3, 3501, &custom)
                .unwrap();
            session.state_mut().add_equipment(3503, 1);
        }
        h.key(38);
        h.key(29);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 245. * scale);
        let signs = |expected: &[(&str, f64, f64, bool)]| {
            recorder.calls.borrow_mut().clear();
            h.frame(ui.clone(), 0., 0., false);
            let calls = recorder.calls.borrow();
            let actual: Vec<_> = calls
                .iter()
                .enumerate()
                .filter(|(_, call)| {
                    matches!(
                        call, UiCall::TextAt { s, .. }
                            if (s.starts_with('+') || s.starts_with('-')) && s != "--"
                    )
                })
                .collect();
            assert_eq!(
                actual.len(),
                expected.len(),
                "native signed runs: {actual:?}"
            );
            for ((index, call), (text, x, y, positive)) in actual.into_iter().zip(expected) {
                let color = if *positive {
                    [20., 84., 208.]
                } else {
                    [204., 48., 0.]
                };
                assert!(
                    matches!(call, UiCall::TextAt { s, x: px, y: py, size: Some(size), r,g,b,a }
                    if s == text && (*px as f64-(ox+(x+19.5)*scale)).abs()<0.001
                        && (*py as f64-y*scale).abs()<0.001
                        && (*size as f64-13.*scale).abs()<0.001
                        && (*r-color[0]/255.).abs()<0.0001 && (*g-color[1]/255.).abs()<0.0001
                        && (*b-color[2]/255.).abs()<0.0001 && *a == 1.),
                    "{call:?}"
                );
                assert!(matches!(
                    calls[index - 1],
                    UiCall::NativeTextStyle { font_idx: 0, .. }
                ));
            }
        };
        let original = serde_json::to_value(h.state.borrow().state()).unwrap();
        signs(&[]);
        assert_eq!(h.bridge.equipment_comparison_delta(0, 3502, 5), 0);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            original
        );
        h.state.borrow_mut().state_mut().player_mut(0).level = 2;
        let mut expected = h.state.borrow().state().clone();
        signs(&[
            ("+10", 189., 392., true),
            ("-5", 189., 417., false),
            ("-4", 283., 391., false),
        ]);
        {
            let calls = recorder.calls.borrow();
            for (text, x, y) in [
                (" 34", 189., 392.),
                (" 28", 189., 417.),
                (" 15", 283., 391.),
                (" 13", 283., 417.),
            ] {
                assert!(calls.iter().any(|call| matches!(call, UiCall::TextAt { s,x:px,y:py,r:0.,g:0.,b:0.,a:1.,.. }
                    if s==text && (*px as f64-(ox+x*scale)).abs()<0.001 && (*py as f64-y*scale).abs()<0.001)));
            }
        }
        assert!(!h.bridge.can_equip(0, 3504));
        assert_eq!(h.bridge.equipment_comparison_delta(0, 3504, 5), 10);
        for (role, id, field) in [
            (-1, 3502, 5),
            (4, 3502, 5),
            (1, 3502, 5),
            (0, 3000, 5),
            (0, 3502, 10),
        ] {
            assert_eq!(h.bridge.equipment_comparison_delta(role, id, field), 0);
        }
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        h.key(51);
        h.key(51);
        expected.equip_from_inventory(0, 3502, &custom).unwrap();
        assert_eq!(h.bridge.equipped_item(0, 0), 3502);
        assert_eq!(h.bridge.inventory_item(2, 0, 0), 3501);
        assert_eq!(h.bridge.equipment_comparison_delta(0, 3501, 5), -10);
        signs(&[]);
        h.key(42);
        signs(&[("-15", 189., 392., false)]);
        h.key(17);
        signs(&[]);
        h.key(17);
        signs(&[
            ("-10", 189., 392., false),
            ("+5", 189., 417., true),
            ("+4", 283., 391., true),
        ]);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
    }
}

#[test]
fn equipment_comparisons_follow_native_accessory_replacement_without_matching_definition_ids() {
    let mut custom = catalog();
    let definitions = Rc::get_mut(&mut custom).unwrap();
    for (id, physical) in [(3667, 2), (3668, 8), (3669, 4)] {
        let mut item = definitions.equipment[&3502].clone();
        item.id = id;
        item.kind = EquipmentType::Accessory;
        item.stats.integers.insert("CA_PHYSICAL".into(), physical);
        definitions.equipment.insert(id, item);
    }
    let h = Harness::with_catalog("OpenPAL4", custom.clone());
    for (equipped, delta) in [(None, 4), (Some(3667), 4), (Some(3668), 2)] {
        if let Some(id) = equipped {
            h.state
                .borrow_mut()
                .state_mut()
                .add_player_equip(0, id, &custom)
                .unwrap();
        }
        let expected = serde_json::to_value(h.state.borrow().state()).unwrap();
        assert_eq!(h.bridge.equipment_comparison_delta(0, 3669, 5), delta);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            expected
        );
    }
    h.state.borrow_mut().state_mut().add_equipment(3668, 1);
    let expected = serde_json::to_value(h.state.borrow().state()).unwrap();
    assert_eq!(h.bridge.equipment_comparison_delta(0, 3668, 5), 6);
    assert_eq!(
        serde_json::to_value(h.state.borrow().state()).unwrap(),
        expected
    );
}

#[test]
fn equipment_labels_follow_native_slot_order_and_show_element_stats() {
    let h = Harness::new();
    let catalog = h.state.borrow().catalog();
    for id in [3558, 3586, 3612] {
        h.state
            .borrow_mut()
            .state_mut()
            .add_player_equip(0, id, &catalog)
            .unwrap();
    }
    let fields = [
        "EFE_WATER",
        "EFE_FIRE",
        "EFE_THUNDER",
        "EFE_AIR",
        "EFE_EARTH",
    ];
    for (index, field) in fields.into_iter().enumerate() {
        h.state
            .borrow_mut()
            .state_mut()
            .player_mut(0)
            .base_stats
            .integers
            .insert(field.into(), 17 + index as i32);
    }
    h.state
        .borrow_mut()
        .state_mut()
        .recalculate_player(0, &catalog)
        .unwrap();
    h.key(38);
    h.key(29);
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.frame(ui, 0., 0., false);
    let calls = recorder.calls.borrow();
    for (name, x, y) in [
        ("Head", 564., 405.),
        ("Body", 401., 446.),
        ("Feet", 564., 446.),
    ] {
        assert!(
            calls.iter().any(|call| {
                matches!(call, UiCall::TextAt { s, x: actual_x, y: actual_y, .. }
                if s == name && *actual_x == x && *actual_y == y)
            }),
            "missing native equipment label {name}"
        );
    }
    for index in 0..5 {
        let text = format!(" {}", 17 + index);
        let expected_y = [391., 417., 442., 468., 493.][index as usize];
        assert!(
            calls.iter().any(|call| {
                matches!(call, UiCall::TextAt { s, x, y, .. }
                if s == &text && *x == 283. && *y == expected_y)
            }),
            "missing elemental equipment stat {index}"
        );
    }
}

#[test]
fn inventory_scroll_arrows_wheel_and_drag_do_not_select_or_activate_rows() {
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let h = Harness::new();
        let catalog = h.state.borrow().catalog();
        for id in 3120..3133 {
            h.state
                .borrow_mut()
                .state_mut()
                .add_property(id, 1, &catalog)
                .unwrap();
        }
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        let first = || match h
            .host
            .call_returning_data("first", vec![h.menu.clone()])
            .unwrap()
        {
            Data::Int(value) => value,
            other => panic!("unexpected first row {other:?}"),
        };
        let scroll = || match h
            .host
            .call_returning_data("scroll", vec![h.menu.clone()])
            .unwrap()
        {
            Data::Float(value) => value,
            other => panic!("unexpected scroll offset {other:?}"),
        };
        h.key(38);
        h.key(28);
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 750. * scale, 420. * scale);
        assert_eq!(first(), 0);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        let original_y = recorder
            .calls
            .borrow()
            .iter()
            .find_map(|call| match call {
                UiCall::TextAt { s, y, .. } if s == "Material 3132" => Some(*y),
                _ => None,
            })
            .unwrap();
        recorder.mouse_wheel_delta.set(-0.5);
        h.frame(ui.clone(), ox + 410. * scale, 70. * scale, false);
        recorder.mouse_wheel_delta.set(0.);
        assert_eq!(first(), 0);
        assert!(
            (scroll() - 8.15).abs() < 0.001,
            "wheel deltas retain sub-row precision"
        );
        h.key(-1);
        h.frame(ui.clone(), 0., 0., false);
        assert!(
            (scroll() - 8.15).abs() < 0.001,
            "an idle tick must preserve pixel scrolling"
        );
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(
            recorder.calls.borrow().iter().any(|call| {
                matches!(call,UiCall::TextAt { s,y,.. } if s=="Material 3132"
                && (*y-(original_y-8.15*scale as f32)).abs()<0.001)
            }),
            "row text must move with the continuous content offset"
        );
        h.click(&ui, ox + 410. * scale, 30. * scale);
        assert_eq!(
            h.action_mode(),
            -1,
            "a clipped row must not capture clicks above the list"
        );
        h.click(&ui, ox + 667. * scale, 210. * scale);
        assert_eq!(first(), 0);
        assert!((scroll() - 24.45).abs() < 0.001);
        h.frame(ui.clone(), ox + 667. * scale, 95. * scale, true);
        h.frame(ui.clone(), ox + 667. * scale, 190. * scale, true);
        h.frame(ui.clone(), ox + 667. * scale, 190. * scale, false);
        assert_eq!(first(), 7);
        assert_eq!(scroll(), 215.);
        assert_eq!(h.bridge.item_quantity(3120), 1);
        h.key(40);
        assert_eq!(
            first(),
            0,
            "keyboard navigation must reveal the selected row"
        );
        assert_eq!(scroll(), 0.);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        let row_y = |name: &str| {
            recorder
                .calls
                .borrow()
                .iter()
                .find_map(|call| match call {
                    UiCall::TextAt { s, y, .. } if s == name => Some(*y),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(
            row_y("Material 3131") - row_y("Material 3132"),
            27. * scale as f32,
            "native row pitch includes rounded SimSun line spacing, separator and item extent"
        );
        assert!(
            !recorder
                .calls
                .borrow()
                .iter()
                .any(|call| { matches!(call, UiCall::FillRect { x0, .. } if *x0 > 0.) }),
            "inventory selection must use native atlas artwork"
        );
        recorder.mouse_wheel_delta.set(-0.5);
        h.frame(ui.clone(), ox + 410. * scale, 70. * scale, false);
        recorder.mouse_wheel_delta.set(0.);
        h.click(&ui, ox + 410. * scale, 95. * scale);
        let captured = h
            .host
            .call_returning_data("action_item", vec![h.menu.clone()])
            .unwrap();
        assert!(
            matches!(captured,Data::Int(value) if value == h.bridge.inventory_item(1,3,1) as i64),
            "fractionally scrolled row clicks must use the visible item, not an unshifted row"
        );
        h.key(38);
        assert_eq!(h.action_mode(), -1);
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 667. * scale, 150. * scale);
        assert!(
            (scroll() - 171.15).abs() < 0.001,
            "track paging uses the viewport height"
        );
        h.click(&ui, ox + 667. * scale, 195. * scale);
        assert_eq!(scroll(), 215., "track paging clamps at the end");
        for id in 3120..3133 {
            h.state
                .borrow_mut()
                .state_mut()
                .add_property(id, -1, &catalog)
                .unwrap();
        }
        h.key(-1);
        assert_eq!(
            scroll(),
            0.,
            "inventory shrink must clamp an old pixel offset"
        );
        assert_eq!(first(), 0);
    }
}

#[test]
fn magic_tab_renders_elements_points_and_learns_with_mastery_and_grants() {
    use shared::openpal4::gameplay::{MagicDefinition, StuntDefinition};
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let defs = Rc::get_mut(&mut custom).unwrap();
        defs.stunts.insert(
            5500,
            StuntDefinition {
                id: 5500,
                name: "猎兽".into(),
                description: "狩猎野兽之法".into(),
                prop: "对野兽伤害提高".into(),
                level_limits: [2, 0, 0, 0],
                consumed_rage: 0,
                ai_cmd_type: 3,
                target: 0,
            },
        );
        defs.stunts.insert(
            5502,
            StuntDefinition {
                id: 5502,
                name: "落星式".into(),
                description: "箭矢如流星".into(),
                prop: "敌方全体减精".into(),
                level_limits: [0, 0, 0, 0],
                consumed_rage: 30,
                ai_cmd_type: 0,
                target: 4,
            },
        );
        for (id, name, desc, prop, element, need_total, need_point) in [
            (5000, "冰咒", "水系初级法术", "敌方单体，减精", 0, 0, 5),
            (5001, "雨润", "水系恢复法术", "我方单体，加精", 0, 5, 5),
            (5006, "炎咒", "火系初级法术", "敌方单体，减精", 1, 0, 5),
        ] {
            defs.magics.insert(
                id,
                MagicDefinition {
                    id,
                    name: name.into(),
                    description: desc.into(),
                    prop: prop.into(),
                    element,
                    need_total_used_point: need_total,
                    need_point,
                    parent_magic: 0,
                    attached_skill: 0,
                    consumed_mp: 15,
                    target: 2,
                    ai_cmd_type: 0,
                },
            );
        }
        let h = Harness::with_catalog(&format!("OpenPAL4MagicTab_{width}"), custom);
        h.state.borrow_mut().state_mut().set_in_team(2, true);
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());

        assert!(h.bridge.tab_enabled(3));
        assert!(h.bridge.open(3));
        h.key(-1);
        assert!(!h.state.borrow().state().any_party_magic_mastered());

        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        let has_text = |needle: &str| {
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == needle))
        };
        assert!(has_text("冰咒") && has_text("雨润"));
        assert!(has_text("水系初级法术") && has_text("敌方单体，减精"));

        // Click BtnMagicPoint1 (5001, needs 5 used points) -> rejected.
        h.click(&ui, ox + 590. * scale, 105. * scale);
        assert!(!h.bridge.magic_learned(0, 5001));
        assert!(!h.state.borrow().state().any_party_magic_mastered());

        // Click BtnMagicPoint0 (5000, needs 0 used, costs 5) -> Tianhe learns 冰咒!
        h.click(&ui, ox + 590. * scale, 75. * scale);
        assert!(h.bridge.magic_learned(0, 5000));
        assert_eq!(h.bridge.magic_element_used_points(0, 0), 5);
        assert_eq!(h.bridge.magic_remaining_points(0), 0);
        assert!(h.state.borrow().state().any_party_magic_mastered());

        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(has_text("已学会"));

        // Switch role via BtnRight -> Mengli (role 2, 10 points), switch to Fire element, learn 炎咒 via Enter.
        h.click(&ui, ox + 665. * scale, 15. * scale);
        h.click(&ui, ox + 750. * scale, 300. * scale);
        h.key(51);
        assert!(h.bridge.magic_learned(2, 5006));
        assert_eq!(h.bridge.magic_remaining_points(2), 5);

        // Switch back to Tianhe (role 0), grant level 2 + story stunt 5502, open PanelStunt.
        h.click(&ui, ox + 390. * scale, 15. * scale);
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().player_mut(0).level = 2;
            session.state_mut().add_skill(0, 5502);
        }
        assert_eq!(h.bridge.stunt_count(0), 2);
        h.click(&ui, ox + 750. * scale, 195. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(has_text("猎兽") && has_text("落星式"));
        assert!(has_text("狩猎野兽之法") && has_text("对野兽伤害提高"));
        h.click(&ui, ox + 450. * scale, 105. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(has_text("箭矢如流星") && has_text("敌方全体减精"));

        // Revoking magic_elements_granted blocks learning further spells.
        h.state
            .borrow_mut()
            .state_mut()
            .grant_magic_system(false, false);
        assert!(!h.bridge.can_learn_magic(2, 5000));
        assert!(!h.bridge.learn_magic(2, 5000));
    }
}

#[test]
fn mission_tab_filters_active_missions_and_unlocked_stories_from_globals() {
    use shared::openpal4::gameplay::{MissionDefinition, StoryDefinition};
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let defs = Rc::get_mut(&mut custom).unwrap();
        for (dep, trunk, qid, name, desc) in [
            (1, 0, 10201, "回房拿弓箭", "回小木屋取弓和剑"),
            (2, 0, 10300, "进洞抓山猪", "追进石沉溪洞"),
            (3, 0, 10600, "洞中找猪妖", "继续深入石沉溪洞"),
            (300, 1, 1, "尚书之子", "去陈州找尚书之子"),
            (301, 1, 2, "钱庄取钱", "到钱庄取回银两"),
            (310, 2, 1, "未触发支线", "不该出现"),
        ] {
            defs.missions.push(MissionDefinition {
                depended_id: dep,
                trunk,
                quest_id: qid,
                name: name.into(),
                picture: String::new(),
                description: desc.into(),
                story_show: 0,
            });
        }
        for (id, name, memo) in [
            (10300, "晚起祭父", "黄山青鸾峰上拜祭亡父"),
            (10400, "石沉溪洞", "追赶大山猪进入石沉溪洞"),
            (10600, "未解锁章节", "等于当前进度不解锁"),
        ] {
            defs.stories.push(StoryDefinition {
                id,
                name: name.into(),
                memo: memo.into(),
            });
        }
        let h = Harness::with_catalog(&format!("OpenPAL4MissionTab_{width}"), custom);
        h.state
            .borrow_mut()
            .state_mut()
            .set_script_globals(vec![10600, 2, 0]);
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());
        h.host
            .call_void("record_mission_list_art", vec![h.menu.clone()])
            .unwrap();

        assert!(h.bridge.tab_enabled(5));
        assert!(h.bridge.open(5));
        h.key(-1);
        assert_eq!(h.bridge.mission_count(), 2);
        assert_eq!(h.bridge.story_count(), 2);

        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        let has_text = |needle: &str| {
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == needle))
        };
        assert!(has_text("洞中找猪妖") && has_text("钱庄取钱"));
        assert!(!has_text("回房拿弓箭") && !has_text("未触发支线"));
        assert!(has_text("继续深入石沉溪洞"));

        // Select second active mission via Down key -> updates EditDescription.
        h.key(42);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(has_text("到钱庄取回银两"));

        // Switch to BtnScenario -> shows unlocked stories (< 10600) and memo in ListStory.
        h.click(&ui, ox + 750. * scale, 250. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(has_text("晚起祭父") && has_text("石沉溪洞"));
        assert!(!has_text("未解锁章节"));
        assert!(has_text("黄山青鸾峰上拜祭亡父"));

        // Click second story row -> updates ListStory memo and uses native MultiColumnList brushes.
        h.click(&ui, ox + 450. * scale, 78. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), ox + 450. * scale, 78. * scale, false);
        assert!(has_text("追赶大山猪进入石沉溪洞"));
        let mission_calls = recorder.calls.borrow();
        assert!(
            !mission_calls.iter().any(|c| matches!(
                c,
                UiCall::FillRect { r, g, b, .. }
                    if (*r - 0.95).abs() < 0.05 && (*g - 0.85).abs() < 0.05 && (*b - 0.35).abs() < 0.05
            )),
            "no fabricated yellow row fill in MissionWindow"
        );
        assert!(
            mission_calls.iter().any(|c| matches!(
                c,
                UiCall::ImageRect {
                    texture_com_id: 9600,
                    ..
                }
            )) && mission_calls.iter().any(|c| matches!(
                c,
                UiCall::ImageRect {
                    texture_com_id: 9601,
                    ..
                }
            )) && mission_calls.iter().any(|c| matches!(
                c,
                UiCall::ImageRect {
                    texture_com_id: 9602,
                    ..
                }
            )) && mission_calls.iter().any(|c| matches!(
                c,
                UiCall::ImageRect {
                    texture_com_id: 9603,
                    ..
                }
            )),
            "MissionWindow List draws native xian, selection, hover, and scrollbar track sprites"
        );
        drop(mission_calls);

        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );
    }
}

#[test]
fn forging_tab_enforces_grants_and_atomically_crafts_founding_recipes() {
    use shared::openpal4::gameplay::PrescriptionDefinition;
    for (width, height, ox, scale) in [
        (800, 600, 0., 1.),
        (1600, 900, 200., 1.5),
        (1600, 1200, 0., 2.),
    ] {
        let mut custom = catalog();
        let defs = Rc::get_mut(&mut custom).unwrap();
        defs.prescriptions.insert(
            8101,
            PrescriptionDefinition {
                id: 8101,
                name: "锋灵刃".into(),
                description: "需要材料3100×2".into(),
                property: "攻击+25".into(),
                kind: 0,
                equip_types: [false; 7],
                product_id: 3502,
                need_potential: 0,
                skill_id: 0,
                price: 450,
                materials: [(3100, 2), (0, 0), (0, 0), (0, 0)],
                bonus_stats: Default::default(),
            },
        );
        defs.prescriptions.insert(
            8000,
            PrescriptionDefinition {
                id: 8000,
                name: "习武".into(),
                description: "锻造配方".into(),
                property: "武+20".into(),
                kind: 1,
                equip_types: [true, true, true, false, false, false, false],
                product_id: 0,
                need_potential: 2,
                skill_id: 0,
                price: 20,
                materials: [(3100, 1), (0, 0), (0, 0), (0, 0)],
                bonus_stats: shared::openpal4::gameplay::CharacterStats {
                    integers: [("CA_PHYSICAL".into(), 20)].into(),
                    ..Default::default()
                },
            },
        );
        let h = Harness::with_catalog(&format!("OpenPAL4ForgingTab_{width}"), custom);
        for granted in [false, true] {
            for in_team in [false, true] {
                {
                    let mut session = h.state.borrow_mut();
                    session.state_mut().grant_menu(4, granted);
                    session.state_mut().set_in_team(3, in_team);
                }
                assert_eq!(h.bridge.tab_enabled(4), in_team);
                assert_eq!(h.bridge.open(4), in_team);
                h.bridge.close();
                assert_eq!(h.state.borrow().request_menu(4, true), granted);
                h.bridge.close();
            }
        }
        {
            let mut session = h.state.borrow_mut();
            session.state_mut().grant_menu(4, false);
            session.state_mut().add_prescription(8101);
            session.state_mut().add_prescription(8000);
            session.state_mut().add_money(200);
        }
        let (recorder, ui) = RecordingUiHost::create();
        recorder.set_display_size(width, height);
        let id = h.host.intern(ui);
        let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
        h.host.root(ui.clone());

        assert!(h.bridge.tab_enabled(4));
        assert!(h.bridge.open(4));
        h.key(-1);
        assert_eq!(h.bridge.prescription_count(0), 1);
        assert_eq!(h.bridge.prescription_count(1), 1);
        assert!(
            !h.bridge.can_forge(8101),
            "insufficient money must block forging"
        );
        assert!(
            !h.bridge.can_forge(8000),
            "Smithery recipe must not forge via Founding"
        );

        // Insufficient money click on anniu1 -> complete no-op.
        let before = serde_json::to_value(h.state.borrow().state()).unwrap();
        h.frame(ui.clone(), 0., 0., false);
        h.click(&ui, ox + 520. * scale, 488. * scale);
        assert_eq!(
            serde_json::to_value(h.state.borrow().state()).unwrap(),
            before
        );

        // Add enough money (total 500 >= 450); stock of 3100 is already 2 -> forge succeeds atomically!
        h.state.borrow_mut().state_mut().add_money(300);
        assert!(h.bridge.can_forge(8101));
        let before_3502 = h.bridge.item_quantity(3502);
        h.click(&ui, ox + 520. * scale, 488. * scale);
        assert_eq!(h.bridge.money(), 50);
        assert_eq!(h.bridge.item_quantity(3100), 0);
        assert_eq!(h.bridge.item_quantity(3502), before_3502 + 1);
        assert!(
            !h.bridge.can_forge(8101),
            "depleted materials block second forge"
        );

        // Switch to ButtonSmithery (mode 1) -> displays 习武 and applies per-instance upgrade to equipped weapon.
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3100, 1, &catalog())
            .unwrap();
        let phys_before = h.bridge.member_value(0, 5);
        h.click(&ui, ox + 750. * scale, 250. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s == "习武"))
        );
        assert!(h.bridge.can_apply_smith(0, 0, 8000));
        assert_eq!(h.bridge.equipped_potential_remaining(0, 0), 3);
        h.click(&ui, ox + 520. * scale, 488. * scale);
        assert_eq!(
            h.bridge.item_quantity(3100),
            1,
            "opening confirmation does not spend materials"
        );
        h.click(&ui, ox + 450. * scale, 320. * scale);
        assert_eq!(
            h.bridge.item_quantity(3100),
            1,
            "cancel does not spend materials"
        );
        h.click(&ui, ox + 520. * scale, 488. * scale);
        h.click(&ui, ox + 330. * scale, 320. * scale);
        assert_eq!(h.bridge.money(), 50);
        assert_eq!(h.bridge.item_quantity(3100), 0);
        assert_eq!(h.bridge.equipped_potential_remaining(0, 0), 1);
        assert_eq!(h.bridge.equipped_forged_count(0, 0), 1);
        assert_eq!(h.bridge.member_value(0, 5), phys_before + 20);
        h.state
            .borrow_mut()
            .state_mut()
            .add_property(3100, 1, &catalog())
            .unwrap();
        h.click(&ui, ox + 520. * scale, 488. * scale);
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        assert!(
            recorder
                .calls
                .borrow()
                .iter()
                .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.contains("灵蕴不足")))
        );
        h.click(&ui, ox + 450. * scale, 320. * scale);
        assert_eq!(h.bridge.item_quantity(3100), 1);
        assert_eq!(h.bridge.equipped_potential_remaining(0, 0), 1);
        // Plain backpack copy (3502) does not inherit the forged instance's bonus when swapped.
        assert!(h.bridge.open(2));
        assert!(h.bridge.equip(0, 3502));
        assert_eq!(h.bridge.member_value(0, 5), phys_before);
        assert_eq!(h.bridge.equipped_forged_count(0, 0), 0);

        // Save/reload preserves prescriptions and smith_system_grants.
        h.state
            .borrow_mut()
            .state_mut()
            .grant_smith_system(false, true, false, false);
        let saved = serde_json::to_string(h.state.borrow().state()).unwrap();
        let restored: shared::openpal4::states::persistent_state::Pal4PersistentState =
            serde_json::from_str(&saved).unwrap();
        assert!(!restored.smith_mode_granted(0));
        assert!(restored.smith_mode_granted(1));
        assert_eq!(
            restored.unlocked_prescriptions_for_mode(0, &h.state.borrow().catalog()),
            vec![8101]
        );
    }
}

#[test]
fn forging_tab_renders_native_captions_headers_columns_and_list_brushes() {
    use shared::openpal4::gameplay::PrescriptionDefinition;
    let mut custom = catalog();
    let defs = Rc::get_mut(&mut custom).unwrap();
    defs.prescriptions.insert(
        8101,
        PrescriptionDefinition {
            id: 8101,
            name: "锋灵刃".into(),
            description: "铸造配方".into(),
            property: "攻击+25".into(),
            kind: 0,
            equip_types: [false; 7],
            product_id: 3502,
            need_potential: 0,
            skill_id: 0,
            price: 450,
            materials: [(3100, 2), (0, 0), (0, 0), (0, 0)],
            bonus_stats: Default::default(),
        },
    );
    defs.prescriptions.insert(
        8000,
        PrescriptionDefinition {
            id: 8000,
            name: "习武".into(),
            description: "锻造配方".into(),
            property: "武+20".into(),
            kind: 1,
            equip_types: [true, true, true, false, false, false, false],
            product_id: 0,
            need_potential: 3,
            skill_id: 0,
            price: 20,
            materials: [(3100, 1), (0, 0), (0, 0), (0, 0)],
            bonus_stats: Default::default(),
        },
    );
    defs.prescriptions.insert(
        8200,
        PrescriptionDefinition {
            id: 8200,
            name: "灵愈".into(),
            description: "注灵配方".into(),
            property: "恢复精".into(),
            kind: 2,
            equip_types: [true, true, true, false, false, false, false],
            product_id: 0,
            need_potential: 2,
            skill_id: 0,
            price: 30,
            materials: [(3100, 1), (0, 0), (0, 0), (0, 0)],
            bonus_stats: Default::default(),
        },
    );
    let h = Harness::with_catalog("OpenPAL4ForgingNativeChrome", custom);
    {
        let mut session = h.state.borrow_mut();
        session.state_mut().set_in_team(3, true);
        session
            .state_mut()
            .grant_smith_system(true, true, true, true);
        session.state_mut().add_prescription(8101);
        session.state_mut().add_prescription(8000);
        session.state_mut().add_prescription(8200);
    }
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());
    h.host
        .call_void("record_forging_list_art", vec![h.menu.clone()])
        .unwrap();
    assert!(h.bridge.open(4));
    h.key(-1);

    let has_tex = |calls: &[UiCall], tex: i32| -> bool {
        calls
            .iter()
            .any(|call| matches!(call, UiCall::ImageRect { texture_com_id, .. } if *texture_com_id == tex))
    };
    let has_yellow_fill = |calls: &[UiCall]| -> bool {
        calls.iter().any(|call| {
            matches!(
                call,
                UiCall::FillRect { r, g, b, .. }
                    if (*r - 0.95).abs() < 0.05 && (*g - 0.85).abs() < 0.05 && (*b - 0.35).abs() < 0.05
            )
        })
    };

    // Mode 0 (Found): 3-column ListPrescription (name / category / level), native headers/brushes/scrollbar, product name in StaticEquipmentCaption, no yellow FillRect.
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 450., 70., false);
    let mode0_calls = recorder.calls.borrow().clone();
    assert!(
        !has_yellow_fill(&mode0_calls),
        "no fabricated yellow row fill in Found mode"
    );
    let expected_product_name = h.bridge.item_name(3502);
    assert!(
        mode0_calls.iter().any(|call| matches!(
            call,
            UiCall::TextAt { x, y, s, .. }
                if *s == expected_product_name && (*x - 136.).abs() < 2. && (*y - 14.).abs() < 2.
        )),
        "Found mode draws the selected prescription's product name inside StaticEquipmentCaption"
    );
    assert!(
        matches!(
            h.host
                .call_returning_data("preview_item", vec![h.menu.clone()])
                .unwrap(),
            Data::Int(3502)
        ),
        "Found mode binds the selected prescription's product for 3D offscreen preview"
    );
    assert!(has_tex(&mode0_calls, 9500), "gy0:xian separator drawn");
    assert!(
        has_tex(&mode0_calls, 9501),
        "OiramLook:MultiListSelectionBrush drawn"
    );
    assert!(
        has_tex(&mode0_calls, 9502),
        "gy0:xuanzhekuang hover brush drawn"
    );
    assert!(
        has_tex(&mode0_calls, 9503),
        "MultiList0:tiao scrollbar track drawn"
    );
    assert!(
        has_tex(&mode0_calls, 9516),
        "gy0:xian2 column divider drawn"
    );
    assert!(
        has_tex(&mode0_calls, 9517) && has_tex(&mode0_calls, 9518) && has_tex(&mode0_calls, 9519),
        "Found mode draws mingcheng + leibie + dengji headers"
    );
    assert!(
        mode0_calls
            .iter()
            .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "锋灵刃"))
            && mode0_calls
                .iter()
                .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "剑")),
        "Found mode renders product category column"
    );

    // Mode 1 (Smithery): draws 73x17 xuyaoqianli header, need_potential=3, and 2-col ListEquipment.
    h.click(&ui, 750., 250.);
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 450., 70., false);
    let mode1_calls = recorder.calls.borrow().clone();
    assert!(
        !has_yellow_fill(&mode1_calls),
        "no fabricated yellow row fill in Smithery mode"
    );
    assert!(
        has_tex(&mode1_calls, 9517) && has_tex(&mode1_calls, 9520) && has_tex(&mode1_calls, 9519),
        "Smithery mode draws xuyaoqianli on ListPrescription and dengji on ListEquipment"
    );
    assert!(
        mode1_calls
            .iter()
            .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "习武"))
            && mode1_calls
                .iter()
                .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "3")),
        "Smithery mode renders need_potential column"
    );

    // Mode 2 (AddMagic): draws xuyaolingxu header and renders need_potential=2.
    h.click(&ui, 750., 300.);
    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 450., 70., false);
    let mode2_calls = recorder.calls.borrow().clone();
    assert!(
        !has_yellow_fill(&mode2_calls),
        "no fabricated yellow row fill in AddMagic mode"
    );
    assert!(
        has_tex(&mode2_calls, 9521),
        "AddMagic mode draws xuyaolingxu header"
    );
    assert!(
        mode2_calls
            .iter()
            .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "灵愈"))
            && mode2_calls
                .iter()
                .any(|c| matches!(c, UiCall::TextAt { s, .. } if s == "2")),
        "AddMagic mode renders need_potential column"
    );
}

#[test]
fn app_factory_and_actor_controller_compile_with_menu_contracts() {
    let host = ScriptHost::new();
    host.set_script_assets(install_script_assets());
    host.load_source_from_path("/yaobow/openpal4/factory.p7")
        .unwrap();
}

#[test]
fn forced_script_menu_can_close_without_unlocking_cutscene_control() {
    let h = Harness::new();
    h.state.borrow_mut().state_mut().set_player_locked(true);
    h.bridge.inner::<Pal4MenuState>().set_available(false);
    h.key(38);
    assert_eq!(h.bridge.active_tab(), -1);
    assert!(h.state.borrow().request_menu(1, true));
    assert!(h.bridge.can_use(0, 3000));
    h.key(0);
    assert_eq!(h.bridge.item_quantity(3000), 1);
    h.key(38);
    assert_eq!(h.bridge.active_tab(), -1);
    assert!(h.state.borrow().state().player_locked());
}

#[test]
fn help_window_opens_from_menu_and_hud_filters_by_plot_and_tracks_read_state() {
    use shared::openpal4::gameplay::{HelpCategory, HelpTipDefinition};

    let mut custom = catalog();
    let defs = Rc::get_mut(&mut custom).unwrap();
    defs.help_categories = vec![
        HelpCategory {
            id: 0,
            name: "新手上路".into(),
        },
        HelpCategory {
            id: 2,
            name: "人物属性".into(),
        },
        HelpCategory {
            id: 9,
            name: "铸造系统".into(),
        },
        HelpCategory {
            id: 10,
            name: "小游戏".into(),
        },
    ];
    defs.help_tips = vec![
        HelpTipDefinition {
            id: 1,
            category: 0,
            title: "角色移动".into(),
            body: "按下鼠标左键并查看【系统】".into(),
            quest_id: 0,
        },
        HelpTipDefinition {
            id: 2,
            category: 0,
            title: "后期提示".into(),
            body: "剧情后期解锁".into(),
            quest_id: 50200,
        },
        HelpTipDefinition {
            id: 10,
            category: 2,
            title: "基本属性".into(),
            body: "精、气、神".into(),
            quest_id: 0,
        },
        HelpTipDefinition {
            id: 11,
            category: 2,
            title: "五灵属性".into(),
            body: "水火雷风土".into(),
            quest_id: 11100,
        },
        HelpTipDefinition {
            id: 20,
            category: 9,
            title: "熔铸".into(),
            body: "锻造武器".into(),
            quest_id: 21700,
        },
    ];

    let h = Harness::with_catalog("OpenPAL4HelpWindow", custom);
    // Plot progress 11100 unlocks quest_id <= 11100 (tips 1, 10, 11), hides 2 (50200) and 20 (21700).
    h.state
        .borrow_mut()
        .state_mut()
        .set_script_globals(vec![11100]);
    assert_eq!(h.bridge.help_category_count(), 2);
    assert_eq!(h.bridge.help_category_id(0), 0);
    assert_eq!(h.bridge.help_category_id(1), 2);
    assert!(h.bridge.help_category_unread(0));
    assert!(h.bridge.help_category_unread(1));
    assert_eq!(h.bridge.help_tip_count(0), 1);
    assert_eq!(h.bridge.help_tip_count(2), 2);
    assert_eq!(h.bridge.help_tip_body(0, 0), "按下鼠标左键并查看【系统】");

    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());
    h.host
        .call_void("record_help_art", vec![h.menu.clone()])
        .unwrap();

    // 1. Open GameMenu on Status tab (0) and click gameInfo.xml btnHelp -> preselects category 2 (人物属性).
    assert!(h.bridge.open(0));
    h.key(-1);
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 772., 26.);
    assert!(h.state.borrow().help_open());
    assert!(h.state.borrow().menu_input_blocked());
    assert_eq!(
        h.host
            .call_returning_data("help_active", vec![h.menu.clone()])
            .unwrap(),
        Data::Int(1)
    );
    // Opening category 2 immediately marks its first tip (id 10) read, while tip 11 stays unread.
    assert!(!h.bridge.help_tip_unread(2, 0));
    assert!(h.bridge.help_tip_unread(2, 1));
    assert!(h.bridge.help_category_unread(1));

    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 0., 0., false);
    let has_text = |needle: &str| {
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.contains(needle)))
    };
    assert!(has_text("新手上路") && has_text("人物属性"));
    assert!(has_text("基本属性") && has_text("五灵属性"));
    assert!(has_text("精、气、神"));
    // Unread badge (texture_com_id 9716 = gy0:equiped) is drawn for unread entries.
    assert!(recorder.calls.borrow().iter().any(|c| matches!(
        c,
        UiCall::ImageRect {
            texture_com_id: 9716,
            ..
        }
    )));

    // Enter moves focus to List2; Down selects tip 11 and marks it read -> category 2 becomes fully read.
    h.key(51);
    assert_eq!(
        h.host
            .call_returning_data("help_focus", vec![h.menu.clone()])
            .unwrap(),
        Data::Int(1)
    );
    h.key(42);
    assert!(!h.bridge.help_tip_unread(2, 1));
    assert!(!h.bridge.help_category_unread(1));

    // ESC steps back from List2 to List1, second ESC closes HelpWindow (leaving GameMenu open).
    h.key(38);
    assert_eq!(
        h.host
            .call_returning_data("help_focus", vec![h.menu.clone()])
            .unwrap(),
        Data::Int(0)
    );
    assert!(h.state.borrow().help_open());
    h.key(38);
    assert!(!h.state.borrow().help_open());
    assert_eq!(h.bridge.active_tab(), 0);

    // 2. Close GameMenu, then open HelpWindow from in-world HUD portrait.xml BtnHelp -> blocks world input.
    h.bridge.close();
    h.key(-1);
    h.state.borrow().advance_menu_input_frame();
    h.state.borrow().advance_menu_input_frame();
    assert!(!h.state.borrow().menu_input_blocked());
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 692., 22.);
    assert!(h.state.borrow().help_open());
    assert!(h.state.borrow().menu_input_blocked());
    // Opening from HUD selects category 0 and marks tip 1 read.
    assert!(!h.bridge.help_tip_unread(0, 0));
    assert!(!h.bridge.help_category_unread(0));

    // Click HelpWindow BtnClose -> closes HelpWindow and restores HUD input after cooldown.
    h.click(&ui, 734., 543.);
    assert!(!h.state.borrow().help_open());
    h.state.borrow().advance_menu_input_frame();
    h.state.borrow().advance_menu_input_frame();
    assert!(!h.state.borrow().menu_input_blocked());
}

#[test]
fn system_settings_renders_gameplay_toggles_and_statistics() {
    let saves = SystemSaves::new();
    let mut definitions = catalog();
    let custom = Rc::get_mut(&mut definitions).unwrap();
    custom.monster_species_count = 10;
    let h = Harness::with_catalog(saves.namespace(), definitions);
    {
        let mut session = h.state.borrow_mut();
        let state = session.state_mut();
        state.add_quest_percentage(25);
        state.add_equipment(3001, 1);
    }
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());

    // Verify native 0x005cc200 defaults: auto_battle=0 (BtnAuto2), battle_seq=2 (BtnSeq3),
    // show_intro=1 (BtnIntro1), clip_distance=1 (BtnClip2).
    assert_eq!(h.bridge.gameplay_setting(0), 0);
    assert_eq!(h.bridge.gameplay_setting(1), 2);
    assert_eq!(h.bridge.gameplay_setting(2), 1);
    assert_eq!(h.bridge.gameplay_setting(3), 1);

    // Open System tab (6) and switch to Settings mode (BtnSystemSetting at 744+26, 360+26).
    assert!(h.bridge.open(6));
    h.key(-1);
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 770., 386.);

    recorder.calls.borrow_mut().clear();
    h.frame(ui.clone(), 0., 0., false);
    let has_text = |needle: &str| {
        recorder
            .calls
            .borrow()
            .iter()
            .any(|call| matches!(call, UiCall::TextAt { s, .. } if s.contains(needle)))
    };
    assert!(has_text("剧情的完成度    25.00%"));
    assert!(has_text("击倒怪物种类    0.00%"));
    assert!(has_text("开启宝箱比率    0.00%"));
    assert!(has_text("战斗胜利比率    0.00%"));
    assert!(has_text("获得特等战斗评分    0次"));
    assert!(has_text("获得四等战斗评分    0次"));

    // Click SettingWindow1 radio buttons: BtnSeq1 (0), BtnAuto3 (2), BtnClip1 (0), BtnIntro2 (0).
    h.click(&ui, 152. + 40., 169. + 16.);
    h.click(&ui, 314. + 40., 210. + 16.);
    h.click(&ui, 502. + 40., 169. + 16.);
    h.click(&ui, 583. + 40., 210. + 16.);
    assert_eq!(h.bridge.gameplay_setting(1), 0);
    assert_eq!(h.bridge.gameplay_setting(0), 2);
    assert_eq!(h.bridge.gameplay_setting(3), 0);
    assert_eq!(h.bridge.gameplay_setting(2), 0);
}

#[test]
fn system_settings_keyboard_focus_traverses_setting_window1_graph() {
    let saves = SystemSaves::new();
    let h = Harness::in_namespace(saves.namespace());
    h.host
        .call_void("record_system_thumbs", vec![h.menu.clone()])
        .unwrap();
    let (recorder, ui) = RecordingUiHost::create();
    recorder.set_display_size(800, 600);
    let id = h.host.intern(ui);
    let ui = h.host.foreign_box("radiance.comdef.IUiHost", id).unwrap();
    h.host.root(ui.clone());

    assert!(h.bridge.open(6));
    h.key(-1);
    h.frame(ui.clone(), 0., 0., false);
    h.click(&ui, 770., 386.);
    assert!(h.bridge.set_audio_volume(false, 0.75));

    let slider_thumbs = || {
        recorder.calls.borrow_mut().clear();
        h.frame(ui.clone(), 0., 0., false);
        recorder
            .calls
            .borrow()
            .iter()
            .filter_map(|call| match call {
                UiCall::ImageRect { texture_com_id, .. }
                    if [9300, 9301].contains(texture_com_id) =>
                {
                    Some(*texture_com_id)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    // Music -> Sound -> SettingWindow1 (BtnSeq1, since default battle_seq=2 selects BtnSeq3).
    h.key(42);
    assert_eq!(slider_thumbs(), vec![9300, 9301]);
    h.key(42);
    assert_eq!(slider_thumbs(), vec![9300, 9300]);
    h.key(44); // Enter activates BtnSeq1 (battle_seq = 0)
    assert_eq!(h.bridge.gameplay_setting(1), 0);

    // Right across row 0: BtnSeq2 -> BtnSeq3 -> BtnClip1 (skips selected BtnClip2).
    h.key(41);
    h.key(41);
    h.key(41);
    h.key(41); // blocked by selected BtnClip2
    h.key(44); // Enter activates BtnClip1 (clip_distance = 0)
    assert_eq!(h.bridge.gameplay_setting(3), 0);

    // Right to now-unselected BtnClip2 -> Down to BtnIntro2 -> Enter (show_intro = 0).
    h.key(41);
    h.key(42);
    h.key(44);
    assert_eq!(h.bridge.gameplay_setting(2), 0);

    // Native 0x0047f402: Up from BtnIntro2 links to BtnAuto3 -> Enter (auto_battle = 2).
    h.key(40);
    h.key(44);
    assert_eq!(h.bridge.gameplay_setting(0), 2);

    // Up from BtnAuto3 -> BtnSeq3 -> Up returns to Sound slider.
    h.key(40);
    h.key(40);
    assert_eq!(slider_thumbs(), vec![9300, 9301]);
    h.key(39);
    assert!((h.bridge.audio_volume(false) - 0.65).abs() < 0.000002);
}

#[test]
fn earth_ball_gating_activation_and_property_use_sounds() {
    let mut definitions = Rc::try_unwrap(catalog()).unwrap();
    definitions.properties.insert(
        3067,
        PropertyDefinition {
            id: 3067,
            name: "土灵珠".into(),
            description: "可瞬间回到迷宫入口。".into(),
            detail: "可瞬间回到迷宫入口。".into(),
            category: 2,
            ai_cmd_type: 6,
            target: 0,
            model: String::new(),
            texture: String::new(),
            usable_by: [true; 4],
            usable_in_menu: false,
            droppable: false,
            price: 0,
            skill_id: 0,
        },
    );
    definitions
        .scene_earthball
        .insert(("Q01".into(), "Q01".into()), false);
    definitions
        .scene_earthball
        .insert(("M01".into(), "1".into()), true);
    let custom = Rc::new(definitions);
    let h = Harness::with_catalog("earth_ball", custom.clone());
    {
        let mut session = h.state.borrow_mut();
        session.state_mut().set_scene("Q01".into(), "Q01".into());
        session.state_mut().add_property(3067, 1, &custom).unwrap();
        session.state_mut().add_property(3000, 2, &custom).unwrap();
        session.state_mut().player_mut(0).hp = 10;
    }

    assert!(h.bridge.open(1));
    // Non-dungeon scene (`EARTHBALL == 0`): disabled and non-droppable.
    assert!(!h.bridge.can_discard(3067));
    assert_eq!(h.bridge.item_target(3067), 0);
    assert!(!h.bridge.can_use(0, 3067));
    assert!(!h.bridge.use_item_in_category(0, 3067, 2));
    assert!(!h.state.borrow().take_pending_earth_ball());

    // Normal property use queues native `WD001` sound feedback.
    assert!(h.bridge.use_item_in_category(0, 3000, 1));
    assert_eq!(h.state.borrow().take_pending_ui_sounds(), vec!["WD001"]);

    // Dungeon scene (`EARTHBALL > 0`): enabled, reusable, caches 3067, queues WA43,
    // schedules EarthBall, and closes the menu without consuming the pearl.
    h.state
        .borrow_mut()
        .state_mut()
        .set_scene("M01".into(), "1".into());
    assert!(h.bridge.can_use(0, 3067));
    assert!(h.bridge.use_item_in_category(0, 3067, 2));
    assert_eq!(h.bridge.item_quantity(3067), 1);
    assert_eq!(h.state.borrow().state().cached_property(2), 3067);
    assert!(h.state.borrow().take_pending_earth_ball());
    assert_eq!(h.state.borrow().take_pending_ui_sounds(), vec!["WA43"]);
    assert_eq!(h.bridge.active_tab(), -1);

    // Equip (`0x44f9c1`) & Unequip (`0x452536`) queue `WA13`;
    // Property (`0x47342d`) & Equipment (`0x44fbea`) Discard queue `WA07`.
    assert!(h.bridge.open(1));
    assert!(h.bridge.discard(3000));
    assert_eq!(h.state.borrow().take_pending_ui_sounds(), vec!["WA07"]);
    assert!(!h.bridge.discard(3067));
    assert!(h.state.borrow().take_pending_ui_sounds().is_empty());

    assert!(h.bridge.open(2));
    {
        h.state.borrow_mut().state_mut().add_equipment(3558, 1);
    }
    assert!(h.bridge.equip(0, 3558));
    assert_eq!(h.state.borrow().take_pending_ui_sounds(), vec!["WA13"]);
    assert!(!h.bridge.unequip(0, 0));
    assert!(h.state.borrow().take_pending_ui_sounds().is_empty());
    assert!(h.bridge.unequip(0, 1));
    assert_eq!(h.state.borrow().take_pending_ui_sounds(), vec!["WA13"]);
    assert!(h.bridge.discard(3558));
    assert_eq!(h.state.borrow().take_pending_ui_sounds(), vec!["WA07"]);
}
