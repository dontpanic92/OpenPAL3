"""Run the original shader ABI regression in a real browser worker."""
import functools
import os
import threading
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parent / "web"
server = ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(SimpleHTTPRequestHandler, directory=root))
threading.Thread(target=server.serve_forever, daemon=True).start()
try:
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(
            executable_path=os.environ.get("CHROME_BINARY"),
            args=["--enable-unsafe-webgpu", "--use-angle=swiftshader", "--enable-features=Vulkan", "--disable-vulkan-surface"],
        )
        page = browser.new_page()
        page.on("console", lambda event: print(event.type, event.text))
        page.on("pageerror", lambda error: print("PAGE ERROR", error))
        page.goto(f"http://127.0.0.1:{server.server_port}/")
        result = page.evaluate("""async () => {
            const base=location.href;
            let url=URL.createObjectURL(new Blob([`
              import init,* as game from "${base}yaobow_lib.js";
              import {attach} from "${base}wasi.js";
              try {
                attach(await init());
                postMessage({result:await game.test_webgpu_renderer()})
              } catch(e) { postMessage({error:String(e?.stack||e)}) }
            `],{type:'text/javascript'}));
            return await new Promise((resolve,reject)=>{
                const w=new Worker(url,{type:'module'});
                const timer=setTimeout(()=>{w.terminate();reject(new Error('GPU test timed out'))},60000);
                w.onmessage=e=>{clearTimeout(timer);w.terminate();URL.revokeObjectURL(url);resolve(e.data)};
                w.onerror=e=>{clearTimeout(timer);w.terminate();reject(new Error(e.message))};
            })
        }""")
        print(result)
        assert result.get("result") == "Original shader ABI, real renderer: [20, 210, 210, 255]; 10 PAL3 programs, fullscreen and offscreen preview passed", result
        browser.close()
finally:
    server.shutdown()
