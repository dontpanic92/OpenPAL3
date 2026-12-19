# PAL5 and PAL5Q start menus

Launch with `yaobow --pal5` or `yaobow --pal5q` and point each game at its own retail installation. Both use the same menu director and shared panels. PAL5 keeps its original intro and animated model backdrop. PAL5Q uses its own title artwork and font, a five-tab soundtrack gallery, and its own save directory. Returning from the soundtrack gallery resumes the Prequel's title track (299).

PAL5Q's retail title setup loads map 9999 (`jiemian`) with fog disabled. Its title effect 944 references model and animation 13528 (`CAMW_BTHM_matou`) at `(7316, -27, 4275)`. The map's `envinfo.env` selects skybox 28001 (`_skybox_mingzhouhh`). The older `Model/load/jiemian*` files are also shipped with PAL5Q, but are not its title backdrop. The Prequel uses the shared map loader for the harbor and drives the scene camera from its authored rig.

The Prequel currently goes from the company splash to the settled title screen. Its full opening effects, title-map NPC and wave scripting, progression-based soundtrack locks, difficulty picker, and DLC title entry are not reproduced. New Game reaches the original script but cannot proceed past the unimplemented `global.ClearTimer` call. The shipped DLC button overlaps New Game and references unrelated atlas art; it is omitted until its native behavior is established.

For installed-asset regression tests, set `PAL5_ASSET_PATH` and `PAL5Q_ASSET_PATH` to the corresponding retail directories, then run `cargo test -p yaobow --lib openpal5::start_menu -- --include-ignored --test-threads=1`. The PAL5 rendering test also requires Vulkan and OpenAL.
