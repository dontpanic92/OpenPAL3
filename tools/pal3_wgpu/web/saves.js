// One transaction stores all original save files, so atomic renames in Rust
// remain atomic on disk; no game resources are written to IndexedDB.
const dbName = "openpal3-wgpu-saves";
function database() {
    return new Promise((resolve,reject)=>{
        const req=indexedDB.open(dbName,1);
        req.onupgradeneeded=()=>req.result.createObjectStore("saves");
        req.onsuccess=()=>resolve(req.result);
        req.onerror=()=>reject(req.error);
    });
}
export async function readSaves() {
    const db=await database();
    try {
        return await new Promise((resolve,reject)=>{
            const req=db.transaction("saves").objectStore("saves").get("pal3");
            req.onsuccess=()=>resolve(req.result||[]);
            req.onerror=()=>reject(req.error);
        });
    } finally {db.close();}
}
export async function writeSaves(files) {
    const db=await database();
    try {
        await new Promise((resolve,reject)=>{
            const tx=db.transaction("saves","readwrite");
            tx.objectStore("saves").put(files,"pal3");
            tx.oncomplete=resolve;
            tx.onabort=tx.onerror=()=>reject(tx.error);
        });
    } finally {db.close();}
}
// Export a standards-compliant, uncompressed ZIP of the original files;
// the save contents remain byte-for-byte unchanged.
export function saveZip(files) {
    const enc=new TextEncoder(), chunks=[], directory=[];
    let offset=0,dirSize=0;
    function crc32(bytes) {
        let crc=0xffffffff;
        for(const b of bytes){crc^=b;for(let i=0;i<8;i++)crc=(crc>>>1)^((crc&1)?0xedb88320:0);}
        return (crc^0xffffffff)>>>0;
    }
    function header(size, fields) {
        const bytes=new Uint8Array(size), view=new DataView(bytes.buffer);
        for(const [at,value,width] of fields)view[width===2?"setUint16":"setUint32"](at,value,true);
        return bytes;
    }
    for(const file of files) {
        if(!file.path.startsWith("/save/yaobow/"))throw Error("Invalid save path");
        const name=enc.encode(file.path.slice(6)), data=new Uint8Array(file.data), crc=crc32(data);
        const local=header(30,[[0,0x04034b50,4],[4,20,2],[6,0x800,2],[14,crc,4],[18,data.length,4],[22,data.length,4],[26,name.length,2]]);
        const central=header(46,[[0,0x02014b50,4],[4,20,2],[6,20,2],[8,0x800,2],[16,crc,4],[20,data.length,4],[24,data.length,4],[28,name.length,2],[42,offset,4]]);
        chunks.push(local,name,data);directory.push(central,name);
        offset+=local.length+name.length+data.length;dirSize+=central.length+name.length;
    }
    const end=header(22,[[0,0x06054b50,4],[8,files.length,2],[10,files.length,2],[12,dirSize,4],[16,offset,4]]);
    return new Blob([...chunks,...directory,end],{type:"application/zip"});
}
// Select the extracted native yaobow save directory (or its extracted ZIP root).
export async function importDirectory(files) {
    const imported=[];
    for(const file of files) {
        const parts=file.webkitRelativePath.split("/");
        const idx=parts.indexOf("yaobow");
        if(idx<0 || parts.slice(idx).some(p=>p===".."||!p||p.includes("\\")))throw Error("请选择 yaobow 存档目录");
        imported.push({path:"/save/"+parts.slice(idx).join("/"),data:new Uint8Array(await file.arrayBuffer())});
    }
    return imported;
}
