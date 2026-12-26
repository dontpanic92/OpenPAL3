local wait = global.Wait
local begin_scene = global.BeginScene
local queue, first, last, producing, draining, in_scene

local function reset_queue()
  queue, first, last, producing, draining = {}, 1, 0, false, false
end

function __pal5_reset_cutscene_queue()
  reset_queue()
  in_scene = false
end
__pal5_reset_cutscene_queue()

local function enqueue(fn)
  last = last + 1
  queue[last] = fn
end

local function drain()
  draining = true
  if first <= last then __pal5_commit_script_state() end
  while first <= last do
    local command = queue[first]
    queue[first] = nil
    first = first + 1
    local was_skipping = __pal5_cutscene_skipping()
    command()
    __pal5_commit_script_state()
    if was_skipping and not __pal5_cutscene_skipping() then
      wait(0)
    end
  end
  __pal5_end_cutscene_skip()
  reset_queue()
end

function __pal5_run_entry(fn, ...)
  if draining then
    -- Map/script callbacks produce records behind the existing tail.
    producing = true
    fn(...)
    producing = false
  else
    producing = in_scene
    fn(...)
    producing = false
    drain()
  end
end

function global.BeginScene(...)
  producing = true
  local args, count = {...}, select("#", ...)
  enqueue(function()
    begin_scene(unpack(args, 1, count))
    in_scene = true
  end)
end

function global.CallScript(id)
  producing = true
  enqueue(function()
    __pal5_call_script(id)
  end)
end

local function wrap(raw, policy)
  return function(...)
    if not producing then return raw(...) end
    local args, count = {...}, select("#", ...)
    enqueue(function()
      if policy == "omit" and __pal5_cutscene_skipping() then return end
      if policy == "stop" or policy == "end" then __pal5_end_cutscene_skip() end
      if policy == "end" then in_scene = false end
      raw(unpack(args, 1, count))
    end)
  end
end

-- Keep immediate getters and internal helper bindings out of the producer.
-- The public movement wrappers already wait on the resulting actor state.
local function queue_commands(namespace, immediate, omit, stop)
  for name, fn in pairs(namespace) do
    if type(fn) == "function" and name:sub(1, 1) ~= "_" and not immediate[name] then
      namespace[name] = wrap(fn, omit[name] and "omit" or stop[name])
    end
  end
end

queue_commands(global, {
  BeginScene = true, CallScript = true, Include = true, Print = true,
  GetGameCycle = true, GetGameMode = true, GetGameStat = true, GetMusicID = true,
  GetItemName = true, GetMonsterPicID = true,
  IsDLCActived = true, IsWaiting = true,
}, {
  Wait = true, WaitForNpcPos = true, WaitForNpcPos3D = true, WaitForNpcAnim = true,
  WaitForNpcTurn = true, WaitForNpcDisappear = true, WaitForPlayerPos = true,
  WaitForCameraLerp = true, WaitForCgEnd = true,
}, {
  EndScene = "end", PlayCg = "stop", Restart = "end",
})
queue_commands(flag, {GetValue = true}, {}, {})
queue_commands(npc, {
  GetAt = true, GetCurrentAnim = true, GetCurrentID = true, GetMonsterPic = true,
  GetPos = true, GetScriptID = true,
  GetTemplateID = true, GetVisible = true, IsArrive = true, IsCreated = true, IsFly = true,
}, {}, {})
queue_commands(player, {
  GetAt = true, GetPos = true, GetLevel = true, GetMainPlayer = true, GetItemCount = true,
  GetMoney = true,
  GetTitle = true, GetTitleStat = true, GetWeaponModelID = true,
  IsArrive = true, IsPlayerInTeam = true,
}, {}, {})
queue_commands(camera, {}, {}, {})
queue_commands(effect, {}, {}, {})
queue_commands(map, {GetCurrentMapID = true, GetScriptID = true, StartWave = true, EndWave = true}, {}, {
  Change = "stop", ChangeNoScript = "stop",
})
queue_commands(ui, {}, {Dialog = true, Dialog_t = true, ShowPicDlg = true}, {
  DialogChoose = "stop", PopoChoose = "stop", ShowModelDlg = "stop",
})
queue_commands(battle, {GetRndNumber = true}, {}, {Begin = "stop"})
