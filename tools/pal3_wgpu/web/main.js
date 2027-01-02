import {readSaves,writeSaves,saveZip,importDirectory} from "./saves.js";
// Original installation stays a collection of browser File handles.
const folder=document.querySelector("#folder"), start=document.querySelector("#start"), status=document.querySelector("#status");
const stop=document.querySelector("#stop"), welcome=document.querySelector("#welcome"), folderName=document.querySelector("#folder-name"), log=document.querySelector("#log");
let canvas=document.querySelector("#canvas"), worker, files=[], audio, nextAudioTime=0;
let logLines=[],stopTimer;
const gameNames={pal3:"仙剑奇侠传三",pal3a:"仙剑奇侠传三外传·问情篇"};
const heldKeys=new Map(), heldButtons=new Map();
function checkAssets() {
    const paths=files.map(f=>f.webkitRelativePath.split("/").slice(1).join("/").toLowerCase());
    const has=(archive,loose)=>paths.includes(archive)||paths.some(p=>p.startsWith(loose+"/"));
    const sce=has("scene/sce.cpk","scene/sce"),scn=has("scene/scn.cpk","scene/scn");
    const game=sce||scn?(sce&&scn?"pal3a":null):has("scene/q01.cpk","scene/q01")?"pal3":null;
    const optional=[["movie/movie.cpk","movie/movie"],["movie/movie_end.cpk","movie/movie_end"],["music/music.cpk","music/music"],["","snd"]];
    return {game,ok:!!game&&has("basedata/basedata.cpk","basedata/basedata"), missing:optional.filter(([a,b])=>!has(a,b)).map(([a,b])=>a||b)};
}
const canStart=()=>checkAssets().ok;
if(!navigator.gpu||!("transferControlToOffscreen" in canvas))status.textContent="当前浏览器不支持游戏运行，请使用支持 WebGPU 的浏览器。";
folder.addEventListener("change",()=>{
    files=[...folder.files];
    const check=checkAssets();
    start.disabled=!check.ok;start.hidden=!check.ok;
    folderName.textContent=files.length?`${files[0].webkitRelativePath.split("/")[0]} · ${files.length} 个文件`:"";
    status.textContent=!check.ok?"请选择完整的仙剑三或问情篇游戏目录。":
        gameNames[check.game]+(check.missing.length?` · 部分影音资源未找到：${check.missing.join("、")}`:" · 目录已就绪。");
});
function reset(message) {
    clearTimeout(stopTimer);
    worker?.terminate();worker=null;
    audio?.close().catch(console.warn);audio=null;nextAudioTime=0;
    heldKeys.clear();heldButtons.clear();
    const replacement=canvas.cloneNode(false);canvas.replaceWith(replacement);canvas=replacement;canvas.hidden=true;welcome.hidden=false;bindCanvas();
    start.disabled=!canStart();start.hidden=!canStart();folder.disabled=false;stop.disabled=true;stop.hidden=true;
    document.querySelector("#import").disabled=false;
    document.title="OpenPAL3 Web";
    status.textContent=message;
}
start.addEventListener("click",()=>{
    const check=checkAssets();if(!check.ok)return;
    if(!("transferControlToOffscreen" in canvas)){status.textContent="浏览器不支持 OffscreenCanvas。";return;}
    if(!navigator.gpu){status.textContent="浏览器不支持 WebGPU。";return;}
    logLines=[];log.textContent="";status.textContent="正在加载游戏，请稍候…";
    audio=new AudioContext();audio.resume().catch(console.warn);
    start.disabled=true;folder.disabled=true;stop.disabled=false;stop.hidden=false;
    worker=new Worker("./worker.js",{type:"module"});
    document.querySelector("#import").disabled=true;
    worker.onmessage=({data})=>{
        if(data.type==="audio"&&audio){
            const frames=data.data.length/2, buffer=audio.createBuffer(2,frames,data.rate);
            const left=buffer.getChannelData(0),right=buffer.getChannelData(1);
            for(let i=0;i<frames;i++){left[i]=data.data[2*i];right[i]=data.data[2*i+1];}
            const source=audio.createBufferSource();source.buffer=buffer;source.connect(audio.destination);
            if(nextAudioTime<audio.currentTime||nextAudioTime>audio.currentTime+0.3)nextAudioTime=audio.currentTime+0.04;
            source.start(nextAudioTime);nextAudioTime+=buffer.duration;
        }
        if(data.type==="title")document.title=data.message;
        if(data.type==="log"){
            const message=String(data.message).replace(/\x1b\[[0-9;]*m/g,"");
            console.log(message);
            logLines.push(message);if(logLines.length>30)logLines.shift();
            log.textContent=logLines.join("\n");log.scrollTop=log.scrollHeight;
        }
        if(data.type==="ready"){welcome.hidden=true;canvas.hidden=false;canvas.focus();}
        if(data.type==="error"){logLines.push(data.message);log.textContent=logLines.join("\n");reset("启动或运行失败。请展开运行诊断查看详情。");}
        if(data.type==="export")download(data.files);
        if(data.type==="stopped")reset("游戏已停止，本地存档已同步。");
    };
    worker.onerror=event=>reset(event.message||"游戏运行失败。");
    const root=files[0].webkitRelativePath.split("/")[0]+"/";
    const assets=files.map(data=>({name:data.webkitRelativePath.slice(root.length),data}));
    const offscreen=canvas.transferControlToOffscreen();
    worker.postMessage({type:"start",game:check.game,assets,canvas:offscreen},[offscreen]);
});
stop.addEventListener("click",()=>{if(worker){releaseAll();stop.disabled=true;worker.postMessage({type:"stop"});stopTimer=setTimeout(()=>reset("游戏已强制停止；未确认最后一次存档同步。"),10000);}});
function forward(type,event) {
    if(!worker)return;
    const rect=canvas.getBoundingClientRect();
    // object-fit: contain letterboxes the canvas inside its CSS box.
    const scale=Math.min(rect.width/canvas.width,rect.height/canvas.height);
    const x=(event.clientX-rect.left-(rect.width-canvas.width*scale)/2)/scale,y=(event.clientY-rect.top-(rect.height-canvas.height*scale)/2)/scale;
    const data={type,key:event.key,code:event.code,button:event.button,x,y,wheel:event.deltaY};
    if(type==="keydown")heldKeys.set(event.code,data);
    if(type==="keyup")heldKeys.delete(event.code);
    if(type==="mousedown")canvas.focus({preventScroll:true});
    if(type==="mousedown")heldButtons.set(event.button,data);
    if(type==="mouseup")heldButtons.delete(event.button);
    worker.postMessage(data);
    if(event.cancelable)event.preventDefault();
}
function releaseAll() {
    if(worker){
        for(const data of heldKeys.values())worker.postMessage({...data,type:"keyup"});
        for(const data of heldButtons.values())worker.postMessage({...data,type:"mouseup"});
    }
    heldKeys.clear();heldButtons.clear();
}
function bindCanvas(){
    for(const type of ["keydown","keyup","mousedown","mouseup","mousemove","wheel"])
        canvas.addEventListener(type,event=>forward(type,event),{passive:false});
    canvas.addEventListener("contextmenu",e=>e.preventDefault());
    canvas.addEventListener("blur",releaseAll);
}
bindCanvas();
window.addEventListener("blur",releaseAll);
window.addEventListener("mouseup",event=>{if(heldButtons.has(event.button))forward("mouseup",event);});
document.addEventListener("visibilitychange",()=>{if(document.hidden)releaseAll();});

function download(files) {
    const a=document.createElement("a");
    const url=URL.createObjectURL(saveZip(files));
    a.href=url;a.download="yaobow-saves.zip";a.click();
    setTimeout(()=>URL.revokeObjectURL(url),1000);
}
document.querySelector("#export").addEventListener("click",async()=>{
    try { if(worker)worker.postMessage({type:"export"});else download(await readSaves()); }
    catch(e){status.textContent=String(e);}
});
document.querySelector("#import").addEventListener("change",async event=>{
    if (!event.target.files.length) return;
    try {
        const files=await importDirectory([...event.target.files]);
        const previous=await readSaves();
        const merged=new Map(previous.map(f=>[f.path,f]));
        if(files.some(f=>merged.has(f.path)) && !confirm("覆盖同名本地存档？")) return;
        for(const f of files)merged.set(f.path,f);
        await writeSaves([...merged.values()]);
        status.textContent="已导入 "+files.length+" 个 OpenPAL3 存档文件。";
    } catch(e){status.textContent=String(e);}
    finally{event.target.value="";}
});
