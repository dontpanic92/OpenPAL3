"""Synthetic, game-data-free test of the browser save store and export."""
import functools
import io
import os
import threading
import tempfile
import zipfile
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parent / "web"
server = ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(SimpleHTTPRequestHandler, directory=root))
threading.Thread(target=server.serve_forever, daemon=True).start()
try:
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get("CHROME_BINARY"))
        page = browser.new_page()
        page.goto(f"http://127.0.0.1:{server.server_port}/")
        # Use the actual welcome page with empty stand-ins for the archive names.
        # PAL3A also contains Q01, so its central scene archives take precedence.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            folder = page.locator("#folder")
            cases = [
                ("pal3", ["basedata/BASEDATA.CPK", "scene/Q01.CPK"], "仙剑奇侠传三"),
                ("pal3a", ["basedata/BASEDATA.CPK", "scene/Q01.CPK", "scene/Sce.cpk", "scene/Scn.cpk"], "仙剑奇侠传三外传·问情篇"),
                ("partial", ["basedata/BASEDATA.CPK", "scene/Q01.CPK", "scene/Scn.cpk"], None),
                ("loose", ["basedata/basedata/init.sce", "scene/sce/Sce/Q01.sce", "scene/scn/Scn/Q01/Q01_1.scn"], "仙剑奇侠传三外传·问情篇"),
            ]
            for name, paths, title in cases:
                install = root / name
                for path in paths:
                    file = install / path
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.touch()
                folder.set_input_files(str(install))
                assert page.locator("#start").is_enabled() == (title is not None)
                if title:
                    assert page.locator("#status").inner_text().startswith(title + " ·")
        page.evaluate("""async () => {
            const saves = await import('/saves.js');
            await saves.writeSaves([
                {path:'/save/yaobow/OpenPAL3/Save/1.json',data:new Uint8Array([1,2,0,255])},
                {path:'/save/yaobow/OpenPAL3A/Save/1.json',data:new Uint8Array([3,4,5])}
            ]);
        }""")
        page.reload()
        result = page.evaluate("""async () => {
            const saves = await import('/saves.js');
            const files = await saves.readSaves();
            const archive = await saves.saveZip(files).arrayBuffer();
            return {files:files.map(f=>({path:f.path,data:[...f.data]})), archive:[...new Uint8Array(archive)]};
        }""")
        assert result["files"] == [
            {"path": "/save/yaobow/OpenPAL3/Save/1.json", "data": [1, 2, 0, 255]},
            {"path": "/save/yaobow/OpenPAL3A/Save/1.json", "data": [3, 4, 5]},
        ]
        with zipfile.ZipFile(io.BytesIO(bytes(result["archive"]))) as archive:
            assert archive.namelist() == ["yaobow/OpenPAL3/Save/1.json", "yaobow/OpenPAL3A/Save/1.json"]
            assert archive.read("yaobow/OpenPAL3/Save/1.json") == bytes([1, 2, 0, 255])
            assert archive.read("yaobow/OpenPAL3A/Save/1.json") == bytes([3, 4, 5])
        browser.close()
        print("PAL3/PAL3A detection, IndexedDB reload and ZIP save export: PASS")
finally:
    server.shutdown()
