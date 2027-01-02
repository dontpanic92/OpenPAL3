import init, * as game from "./yaobow_lib.js";
import {attach} from "./wasi.js";
import {readSaves,writeSaves} from "./saves.js";

let running=false,stopping=false,ready=false,presented=false,input=[],lastSave=0,pending=null,flush=Promise.resolve();
function persist(force=false) {
    const snapshot=game.save_snapshot(force);
    if(snapshot)pending=snapshot;
    flush=flush.catch(()=>{}).then(async()=>{
        if(!pending)return;
        const files=pending;
        await writeSaves(files);
        if(pending===files)pending=null;
    });
    return flush;
}
function deliver(event) {
    if(!ready){input.push(event);return;}
    if(event.type==="keydown"||event.type==="keyup"){
        const aliases={Space:"space",ArrowLeft:"left",ArrowRight:"right",ArrowUp:"up",ArrowDown:"down",Backquote:"tilde",ControlLeft:"control",ControlRight:"control",NumpadEnter:"numpadenter"};
        const key=aliases[event.code]||(event.code?.startsWith("Key")?event.code.slice(3):event.code?.startsWith("Digit")?event.code.slice(5):event.code);
        if(key)game.web_key(key,event.type==="keydown");
    } else {
        const buttons={0:1,2:3,1:5};
        const kind=event.type==="mousemove"?0:event.type==="wheel"?7:buttons[event.button]+(event.type==="mouseup"?1:0);
        if(Number.isFinite(kind))game.web_mouse(kind,event.x||0,event.y||0,event.type==="wheel"?-event.wheel/100:0);
    }
}
async function stop() {
    if(stopping)return;
    stopping=true;running=false;
    if(ready){game.web_stop();await persist(true);}
    postMessage({type:"stopped"});
}
function fail(error){running=false;postMessage({type:"error",message:String(error?.stack||error)});}
function schedule(){ if(self.requestAnimationFrame)requestAnimationFrame(tick);else setTimeout(()=>tick(performance.now()),16); }
function tick(now) {
    if(!running)return;
    try {
        if(!game.web_tick()){stop().catch(fail);return;}
        if(!presented){presented=true;postMessage({type:"ready"});}
        if(now-lastSave>1000){lastSave=now;persist().catch(e=>postMessage({type:"log",message:"Save sync failed: "+e}));}
        schedule();
    } catch(e){fail(e);}
}
self.onmessage=async({data})=>{
    try {
        if(data.type==="stop"){await stop();return;}
        if(data.type==="export"){const files=ready?(await persist(true),game.save_snapshot(true)):await readSaves();postMessage({type:"export",files});return;}
        if(data.type!=="start"){deliver(data);return;}
        const exports=await init();attach(exports);
        postMessage({type:"log",message:"WebGPU: restoring local saves and mounting local assets"});
        const saves=await readSaves();
        if(stopping)return;
        await game.start_pal3(data.game,data.canvas,data.assets,saves);
        ready=true;
        if(stopping){game.web_stop();return;}
        for(const event of input.splice(0))deliver(event);
        running=true;schedule();
    } catch(e){fail(e);}
};
