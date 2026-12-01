#![cfg_attr(target_os = "ps2", feature(c_variadic))]

//! Thin binary entry point. All app logic lives in `yaobow_lib`.

use shared::GameType;
#[cfg(feature = "agent")]
use shared::agent_common::AgentBootOptions;
use yaobow_lib::{BootOptions, boot_for, run_app};

#[cfg(target_os = "ps2")]
mod ps2_c_abi;

#[cfg(target_os = "ps2")]
getrandom::register_custom_getrandom!(ps2_random);

#[cfg(target_os = "ps2")]
fn ps2_random(bytes: &mut [u8]) -> Result<(), getrandom::Error> {
    let mut state = std::os::ps2::cpu_cycles();
    for byte in bytes {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (state >> 24) as u8;
    }
    Ok(())
}

#[cfg(not(any(
    feature = "pal3",
    feature = "pal3a",
    feature = "pal4",
    feature = "pal5",
    feature = "pal5q",
    feature = "swd5",
    feature = "swdhc",
    feature = "swdcf",
    feature = "gujian",
    feature = "gujian2",
)))]
compile_error!("Enable at least one game feature, for example --features pal3");

pub fn main() {
    radiance::application::Application::set_panic_hook();
    #[cfg(target_os = "ps2")]
    packfs::reserve_ps2_cpk_decode_heap();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--test") {
        return;
    }
    let opts = match parse_boot_options(&args) {
        Ok(opts) => opts,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    #[cfg(feature = "agent")]
    let agent_enabled = opts.agent_opts.is_some();
    #[cfg(not(feature = "agent"))]
    let agent_enabled = false;
    init_logger(agent_enabled);
    shared::video::register_opengb_video_decoders();
    #[cfg(feature = "gujian")]
    if opts.initial_game == Some(GameType::Gujian) {
        yaobow_lib::run_opengujian();
        return;
    }
    run_app(opts);
}

fn parse_boot_options(args: &[String]) -> Result<BootOptions, String> {
    let game = match args.first() {
        Some(flag) => {
            let game = flag
                .strip_prefix("--")
                .and_then(GameType::from_config_key)
                .ok_or_else(|| format!("Unknown game option: {flag}"))?;
            if !game.is_enabled() {
                return Err(format!(
                    "{} support is not enabled in this build",
                    game.config_key()
                ));
            }
            Some(game)
        }
        None => {
            #[cfg(vita)]
            if GameType::PAL4.is_enabled() {
                return Ok(boot_for(GameType::PAL4));
            }
            if cfg!(feature = "launcher") {
                None
            } else {
                let mut enabled = GameType::enabled();
                let game = enabled.next().ok_or("No games enabled")?;
                if enabled.next().is_some() {
                    return Err(
                        "Select a game with --<game>, or enable the launcher feature".into(),
                    );
                }
                Some(game)
            }
        }
    };
    let opts = game.map(boot_for).unwrap_or_default();
    #[cfg(feature = "agent")]
    {
        return Ok(opts.with_agent_opts_opt(parse_agent_args(&args[args.len().min(1)..])?));
    }
    #[cfg(not(feature = "agent"))]
    {
        if args.len() > 1 {
            return Err("Additional options require the agent feature".into());
        }
        Ok(opts)
    }
}

#[cfg(feature = "agent")]
fn parse_agent_args(args: &[String]) -> Result<Option<AgentBootOptions>, String> {
    let mut port = None;
    let mut bind = None;
    let mut token = None;
    let mut reply_timeout = None;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| format!("Missing value for {flag}"))?;
        match flag.as_str() {
            "--agent-port" => port = Some(value.parse::<u16>().map_err(|error| error.to_string())?),
            "--agent-bind" => {
                bind = Some(
                    value
                        .parse::<std::net::IpAddr>()
                        .map_err(|error| error.to_string())?,
                )
            }
            "--agent-token" => token = Some(value.clone()),
            "--agent-reply-timeout-secs" => {
                reply_timeout = Some(std::time::Duration::from_secs(
                    value
                        .parse::<u64>()
                        .map_err(|error| error.to_string())?
                        .min(300),
                ))
            }
            _ => return Err(format!("Unknown option: {flag}")),
        }
    }
    Ok(port.map(|port| {
        let mut opts = AgentBootOptions::loopback(port);
        opts.bind_ip = bind;
        opts.token = token;
        opts.reply_timeout = reply_timeout;
        opts
    }))
}

fn init_logger(agent_enabled: bool) {
    let _ = agent_enabled;
    #[cfg(any(windows, linux, macos, android))]
    {
        let logger = simple_logger::SimpleLogger::new();
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "android"))]
        let logger = logger.with_utc_timestamps();
        #[cfg(feature = "agent")]
        if agent_enabled {
            log::set_boxed_logger(Box::new(TeeLogger {
                agent: agent_server::AgentLogSink::new(4096).leak(),
                console: logger,
            }))
            .expect("install tee logger");
            log::set_max_level(log::LevelFilter::Trace);
            return;
        }
        logger.init().unwrap();
    }
    #[cfg(vita)]
    {
        let logger = simplelog::WriteLogger::new(
            simplelog::LevelFilter::Error,
            simplelog::Config::default(),
            std::fs::File::create("ux0:data/yaobow.log").unwrap(),
        );

        simplelog::CombinedLogger::init(vec![logger]).unwrap();
    }

    #[cfg(target_os = "ps2")]
    {
        log::set_logger(&Ps2ConsoleLogger).expect("install PS2 console logger");
        log::set_max_level(log::LevelFilter::Trace);
    }
}

#[cfg(target_os = "ps2")]
struct Ps2ConsoleLogger;

#[cfg(target_os = "ps2")]
impl log::Log for Ps2ConsoleLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        eprintln!("[{}] {}", record.level(), record.args());
    }

    fn flush(&self) {}
}

/// Two-way fan-out logger used when the agent server is enabled. Each
/// record is mirrored into the ring-buffered `AgentLogSink` (drained
/// by `/v1/log/tail`) **and** into `SimpleLogger` (which formats and
/// prints to stdout). `enabled`/`flush` short-circuit through both
/// backends so existing level filters keep working.
#[cfg(all(feature = "agent", not(any(vita, target_os = "ps2"))))]
struct TeeLogger {
    agent: &'static agent_server::AgentLogSink,
    console: simple_logger::SimpleLogger,
}

#[cfg(all(feature = "agent", not(any(vita, target_os = "ps2"))))]
impl log::Log for TeeLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        self.agent.enabled(metadata) || self.console.enabled(metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        self.agent.log(record);
        if self.console.enabled(record.metadata()) {
            self.console.log(record);
        }
    }

    fn flush(&self) {
        self.agent.flush();
        self.console.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_boot_respects_launcher_and_title_selection() {
        let result = parse_boot_options(&[]);
        if cfg!(vita) && GameType::PAL4.is_enabled() {
            assert!(result.unwrap().initial_game == Some(GameType::PAL4));
        } else if cfg!(feature = "launcher") {
            assert!(result.unwrap().initial_game.is_none());
        } else if GameType::enabled().count() == 1 {
            assert!(result.unwrap().initial_game == GameType::enabled().next());
        } else {
            assert!(result.is_err());
        }
    }

    #[test]
    fn disabled_titles_are_rejected_before_boot() {
        for game in GameType::all()
            .iter()
            .copied()
            .filter(|game| !game.is_enabled())
        {
            let result = parse_boot_options(&[format!("--{}", game.config_key())]);
            assert!(matches!(result, Err(error) if error.contains("not enabled")));
        }
    }

    #[test]
    fn enabled_titles_can_be_selected_explicitly() {
        for game in GameType::enabled() {
            let opts = parse_boot_options(&[format!("--{}", game.config_key())]).unwrap();
            assert!(opts.initial_game == Some(game));
        }
    }

    #[cfg(not(feature = "agent"))]
    #[test]
    fn automation_options_require_the_agent_feature() {
        let game = GameType::enabled().next().unwrap();
        let result = parse_boot_options(&[
            format!("--{}", game.config_key()),
            "--agent-port".into(),
            "8765".into(),
        ]);
        assert!(matches!(result, Err(error) if error.contains("agent feature")));
    }
}

#[used]
#[unsafe(export_name = "_newlib_heap_size_user")]
pub static _NEWLIB_HEAP_SIZE_USER: u32 = 216 * 1024 * 1024;
