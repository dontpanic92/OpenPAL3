use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use anyhow::{Context, Result, ensure};
use lua50_32_sys::{self as lua, lua_State};
use mini_fs::MiniFs;
use rand::Rng;
use shared::{openpal5::script::ScriptIndex, scripting::lua50_32::Lua5032Vm};

use super::{Placement, patrol};

pub(super) struct Cast {
    pub actors: Vec<Placement>,
    pub route: Vec<([f32; 2], f32)>,
    pub delays: [f32; 3],
    pub wakes: [u32; 2],
    pub passenger: Option<u32>,
}

#[derive(Default)]
struct Commands {
    events: Vec<(u32, Vec<f64>)>,
    choice: Option<u32>,
}

extern "C" fn record(state: *mut lua_State) -> i32 {
    unsafe {
        let context =
            lua::lua_touserdata(state, lua::LUA_GLOBALSINDEX - 1).cast::<RefCell<Commands>>();
        let mut commands = (*context).borrow_mut();
        let op = lua::lua_tonumber(state, 1) as u32;
        if op == 0 {
            let lo = lua::lua_tonumber(state, 2) as u32;
            let hi = lua::lua_tonumber(state, 3) as u32;
            let choice = commands
                .choice
                .or_else(|| (lo <= hi).then(|| rand::thread_rng().gen_range(lo..=hi)));
            if let Some(value) = choice.filter(|value| (lo..=hi).contains(value)) {
                lua::lua_pushnumber(state, f64::from(value));
                return 1;
            }
            return 0;
        }
        let args = (2..=lua::lua_gettop(state))
            .map(|index| {
                if lua::lua_type(state, index) == lua::LUA_TNUMBER as i32 {
                    lua::lua_tonumber(state, index)
                } else {
                    f64::NAN
                }
            })
            .collect();
        commands.events.push((op, args));
        0
    }
}

const BINDINGS: &str = r#"
io, os, debug, loadlib, dofile, loadfile, require = nil, nil, nil, nil, nil, nil, nil
local flags = {}
flag = {
    GetValue = function(id) return flags[id] or 0 end,
    SetValue = function(id, value) flags[id] = value end,
}
local function command(op)
    return function(...) return harbor_command(op, unpack(arg)) end
end
battle = {GetRndNumber = command(0)}
global = {CallScript = command(1), AddTimer = command(2)}
npc = {
    Create = command(3), CreateFloat = command(4), SetAtPos = command(5),
    SetAnim = command(6), ScaleTo = command(7), AddRefItem = command(8),
    SetHeadRot = command(9), SetPatrolType = command(10), AddPatrolPoint = command(11),
    CreateSE = command(12), StopSE = command(13),
}
"#;

pub(super) fn load(
    vfs: &MiniFs,
    map: i32,
    script: u32,
    cycle: u32,
    choice: Option<u32>,
) -> Result<Cast> {
    let index = ScriptIndex::load(vfs)?;
    let commands = Rc::new(RefCell::new(Commands {
        choice,
        ..Commands::default()
    }));
    let vm = Lua5032Vm::create(commands.clone());
    vm.register("harbor_command", Some(record));
    vm.load_chunk(BINDINGS.as_bytes(), "harbor API")?;
    vm.load_chunk(
        format!("global.GetGameCycle = function() return {cycle} end\nmap = {{GetCurrentMapID = function() return {map} end}}").as_bytes(),
        "harbor state",
    )?;
    let run = |id| -> Result<_> {
        let (name, source) = index.load_source(vfs, id)?;
        vm.load_chunk(&source, &name)?;
        ensure!(
            name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "invalid harbor script name {name}"
        );
        vm.load_chunk(format!("{name}()").as_bytes(), "harbor callback")?;
        Ok(std::mem::take(&mut commands.borrow_mut().events))
    };

    let mut cast = Cast {
        actors: Vec::new(),
        route: Vec::new(),
        delays: [0.; 3],
        wakes: [0; 2],
        passenger: None,
    };
    let mut deferred = VecDeque::new();
    let mut timers = Vec::new();
    let mut effects = Vec::new();
    let mut events = run(script)?;
    let mut calls = 0;
    loop {
        for (op, args) in events.drain(..) {
            ensure!(
                args.iter().all(|v| v.is_finite()),
                "invalid arguments to harbor command {op}"
            );
            match (op, args.as_slice()) {
                (1, [id]) => deferred.push_back(*id as u32),
                (2, [delay, id]) if *delay > 0. => timers.push((*delay as f32, *id as u32)),
                (3, [id, handle, x, z]) => cast.actors.push(placement(*id, *handle, *x, *z, None)),
                (4, [id, handle, x, y, z]) => {
                    cast.actors
                        .push(placement(*id, *handle, *x, *z, Some(*y as f32)))
                }
                (5, [id, x, z]) => actor(&mut cast, *id)?.face = Some([*x as f32, *z as f32]),
                (6, [id, clip]) => actor(&mut cast, *id)?.animation = Some(*clip as i32),
                (7, [id, percent, _]) => actor(&mut cast, *id)?.scale = *percent as f32 * 0.01,
                (8, [id, socket, model]) => {
                    actor(&mut cast, *id)?.attachment = Some((*socket as u8, *model as u32))
                }
                (9, [id, x, y, 1., 100.]) => {
                    actor(&mut cast, *id)?.head_turn = Some([*x as f32, *y as f32])
                }
                (10, [id, 0.]) if *id as u32 == patrol::HANDLE => (),
                (11, [id, x, z, dwell]) if *id as u32 == patrol::HANDLE => {
                    cast.route.push(([*x as f32, *z as f32], *dwell as f32))
                }
                (12, [527., effect]) => effects.push(*effect as u32),
                _ => anyhow::bail!("unsupported harbor command {op} {args:?}"),
            }
        }
        let Some(id) = deferred.pop_front() else {
            break;
        };
        calls += 1;
        ensure!(calls <= 16, "too many queued harbor startup callbacks");
        events = run(id)?;
    }
    let [(wave_delay, _), (docked_delay, ship_callback)] = timers.as_slice() else {
        anyhow::bail!("expected the wave timer followed by the ship timer");
    };
    let [wake, passengers @ ..] = effects.as_slice() else {
        anyhow::bail!("harbor script did not create its initial ship wake");
    };
    ensure!(passengers.len() <= 1, "unexpected initial ship effects");
    cast.passenger = passengers.first().copied();
    // Resolve the stock two-phase loop through its callbacks before staging any entities.
    let (sailing_wake, sailing_delay) = ship_transition(&run, *ship_callback, 1, passengers)?;
    let (docked_wake, next_docked_delay) = ship_transition(&run, *ship_callback, 0, passengers)?;
    ensure!(
        (*wake, *docked_delay) == (docked_wake, next_docked_delay),
        "harbor ship callback did not return to its initial phase"
    );
    cast.delays = [*wave_delay, *docked_delay, sailing_delay];
    cast.wakes = [*wake, sailing_wake];
    Ok(cast)
}

fn ship_transition(
    run: &impl Fn(u32) -> Result<Vec<(u32, Vec<f64>)>>,
    callback: u32,
    clip: i32,
    passengers: &[u32],
) -> Result<(u32, f32)> {
    let events = run(callback)?;
    let [(6, animation), (13, stop), (12, wake), tail @ ..] = events.as_slice() else {
        anyhow::bail!("unsupported harbor ship transition");
    };
    ensure!(
        animation.as_slice() == [527., f64::from(clip)] && stop.as_slice() == [527.],
        "unexpected ship transition target"
    );
    let [527., wake] = wake.as_slice() else {
        anyhow::bail!("invalid ship wake command")
    };
    let Some(((1, call), mounts)) = tail.split_last() else {
        anyhow::bail!("ship transition did not rearm")
    };
    ensure!(
        mounts.len() == passengers.len()
            && mounts
                .iter()
                .zip(passengers)
                .all(|((op, args), passenger)| *op == 12
                    && args.as_slice() == [527., f64::from(*passenger)]),
        "unexpected ship passenger transition"
    );
    let [rearm] = call.as_slice() else {
        anyhow::bail!("invalid ship rearm command")
    };
    let timer = run(*rearm as u32)?;
    let [(2, args)] = timer.as_slice() else {
        anyhow::bail!("ship callback did not enqueue one timer")
    };
    let [delay, next] = args.as_slice() else {
        anyhow::bail!("invalid ship timer command")
    };
    ensure!(
        delay.is_finite() && *delay > 0. && *next == f64::from(callback),
        "unexpected ship timer callback"
    );
    Ok((*wake as u32, *delay as f32))
}

fn placement(npc: f64, handle: f64, x: f64, z: f64, height: Option<f32>) -> Placement {
    Placement {
        npc: npc as i32,
        handle: handle as u32,
        xz: [x as f32, z as f32],
        height,
        face: None,
        animation: None,
        scale: 1.,
        attachment: None,
        head_turn: None,
    }
}

fn actor(cast: &mut Cast, handle: f64) -> Result<&mut Placement> {
    cast.actors
        .iter_mut()
        .find(|actor| actor.handle == handle as u32)
        .with_context(|| format!("harbor script references missing handle {handle}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_fs::RamFs;

    #[test]
    fn authored_cast_changes_placement_route_and_callback_delays() {
        let mut files = RamFs::new();
        files.touch(
            "Config/data/scriptlist.ini",
            &b"[.]\n51=entry\n52=arm\n53=switch"[..],
        );
        files.touch(
            "script/entry.lua",
            &br#"
function entry()
    npc.CreateFloat(17, 527, 1, 2, 3)
    if global.GetGameCycle() == 3 and battle.GetRndNumber(2, 9) == 7 then
        npc.Create(42, 455, 8, 9)
        npc.SetPatrolType(455, 0)
        npc.AddPatrolPoint(455, 10, 11, 12)
        npc.SetAtPos(455, 20, 30)
    end
    global.CallScript(52)
    flag.SetValue(1, 0)
    npc.CreateSE(527, 200)
    global.AddTimer(2, 54)
end
"#[..],
        );
        files.touch(
            "script/arm.lua",
            &br#"
function arm()
    if flag.GetValue(1) == 0 then global.AddTimer(5, 53)
    else global.AddTimer(9, 53) end
end
"#[..],
        );
        files.touch(
            "script/switch.lua",
            &br#"
function switch()
    local next_phase = 1 - flag.GetValue(1)
    npc.SetAnim(527, next_phase)
    npc.StopSE(527)
    npc.CreateSE(527, 200 + next_phase)
    flag.SetValue(1, next_phase)
    global.CallScript(52)
end
"#[..],
        );
        let vfs = MiniFs::new(false).mount("/", files);
        let cast = load(&vfs, 9999, 51, 3, Some(7)).unwrap();
        assert_eq!(cast.actors[0].height, Some(2.));
        assert_eq!(cast.actors[1].face, Some([20., 30.]));
        assert_eq!(cast.route, [([10., 11.], 12.)]);
        assert_eq!(cast.delays, [2., 5., 9.]);
        assert_eq!(cast.wakes, [200, 201]);
        let cast = load(&vfs, 9999, 51, 3, Some(6)).unwrap();
        assert_eq!(cast.actors.len(), 1);
        assert!(cast.route.is_empty());
    }
}
