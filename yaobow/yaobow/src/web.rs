use wasm_bindgen::prelude::*;

mod c_alloc;

#[wasm_bindgen(inline_js = "export function web_log(message) { self.postMessage({type:'log',message}); }")]
extern "C" { fn web_log(message: &str); }

struct WebLogger;
impl log::Log for WebLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool { true }
    fn log(&self, record: &log::Record<'_>) {
        web_log(&format!("{} [{}] {}", record.level(),record.target(), record.args()));
    }
    fn flush(&self) {}
}
static LOGGER: WebLogger = WebLogger;

#[wasm_bindgen]
pub async fn start_pal3(game_key: String, canvas: web_sys::OffscreenCanvas, files: js_sys::Array, saves: js_sys::Array) -> Result<(), JsValue> {
    let game=shared::GameType::from_config_key(&game_key)
        .filter(|game| game.is_pal3_family() && game.is_enabled())
        .ok_or_else(|| JsValue::from_str("Unsupported PAL3 game"))?;
    let _=log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Info);
    radiance::application::Application::set_panic_hook();
    shared::storage::restore(&saves)?;
    packfs::browser::mount_assets(&files)?;
    radiance::rendering::initialize_webgpu(canvas).await?;
    shared::init_perf_from_env();
    shared::theme_runtime::register_yaobow_theme();
    shared::video::register_opengb_video_decoders();
    crate::run_app(crate::boot_for(game).with_asset_path("/game".to_owned()));
    Ok(())
}
#[wasm_bindgen]
pub fn web_tick() -> bool { radiance::application::web_tick() }
#[wasm_bindgen]
pub fn web_stop() { radiance::application::web_stop() }
#[wasm_bindgen]
pub fn web_key(name: &str, down: bool) { radiance::application::web_key(name,down) }
#[wasm_bindgen]
pub fn web_mouse(kind:u32,x:f32,y:f32,value:f32) { radiance::application::web_mouse(kind,x,y,value) }
#[wasm_bindgen]
pub fn save_snapshot(force: bool) -> JsValue {
    shared::storage::snapshot(force).map(JsValue::from).unwrap_or(JsValue::NULL)
}
#[wasm_bindgen]
pub async fn test_webgpu_renderer() -> Result<String, JsValue> {
    use shared::openpal3::presentation::{programs::*,Pal3ScreenBump};
    radiance::rendering::test_webgpu_renderer(&[
        &PAL3_ACTOR_PROGRAM,&PAL3_MSH_ACTOR_PROGRAM,&PAL3_MV3_ACTOR_PROGRAM,&PAL3_GEOM_PROGRAM,
        &PAL3_LIGHTMAP_PROGRAM,&PAL3_PROP_PROGRAM,&PAL3_PARTICLE_PROGRAM,&PAL3_QUAD_PROGRAM,
        &PAL3_SCENE_SPRITE_PROGRAM,&PAL3A_SHADOW_PROGRAM
    ],Pal3ScreenBump::effect()).await
}
