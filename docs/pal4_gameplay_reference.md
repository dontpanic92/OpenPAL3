# PAL4 gameplay data and UI reference

This reference records clean-room inspection of shipped binary assets and
compiled scripts for the PAL4 gameplay/UI work. It distinguishes stored facts
from runtime behavior that still needs verification. The initial data survey
used assets only; the follow-up native-state trace below inspects the installed
executable's loaded machine code. No third-party reimplementation or internal
development material was used. The decoder and inspector do not change game state.

## Reproducing the inspection

`pal4_data_inspect` depends on the archive/format crates, not the rendering,
audio, or video engine. Pass an archive from a legally installed game:

```powershell
cargo run --release -p pal4_data_inspect -- --archive 'F:\PAL4\gamedata\database.cpk'
cargo run --release -p pal4_data_inspect -- --archive 'F:\PAL4\gamedata\database.cpk' --entry Pal4db.db --table Property
cargo run --release -p pal4_data_inspect -- --archive 'F:\PAL4\gamedata\database.cpk' --entry Pal4db.db --enumeration EquipType
cargo run --release -p pal4_data_inspect -- --archive 'F:\PAL4\gamedata\ui.cpk'
```

Omitting `--entry` lists archive files. A `.db` entry decodes to JSON with
columns in disk order and positional row values. `--table` / `--enumeration`
select a named section; omitting both decodes the whole database.
Other entries print their byte length, MD5, and first 512 bytes.
`--hex-offset <decimal-offset>` inspects another region without decoding.
Do not commit extracted databases, textures, fonts, or generated data dumps.

The inspected archive SHA-256 values were:

| Archive | SHA-256 |
| --- | --- |
| `gamedata\database.cpk` | `b093dc0cf3d82613a9d54759e3235ea4f8332b016fc5ea9a0063478df03dfc2b` |
| `gamedata\ui.cpk` | `a81ae971616af98dd8550100bc9607fd2f4238a097f2ea1db55f24754bee7522` |
| `gamedata\script.cpk` | `d103d9b65f55573098da288f7ac143859efc063c120b2f4f404ddd994c41c85b` |

All three database entries decoded to their exact ends. The extracted copies
of all 37 script modules and 63 layout XML files matched their packed entries
byte-for-byte, checked by MD5. Counts and numeric examples below describe this
corpus, not guarantees about every distribution or mod.

## Database wire format

Implementation: `yaobow\fileformats\src\pal4\database.rs`.
These are not SQLite databases, nor PAL3 fixed-record GDB files.

All numbers are little-endian. Strings are a `u32` byte length followed by
GBK bytes, without an implicit terminator. The file consists of:

1. String `GAME_DB_FLAG`, marker `0x01321844`, enum count.
2. Each enum: name, marker `0x0132188f`, description, value count,
   `(i32 value, string label)` pairs, marker `0x01321890`.
3. Table count, followed by the tables below. There is no final file marker.

Each table contains a name, marker `0x01321841`, stored name, description,
an unidentified header word, column count, and row count. The header word
is zero throughout the inspected corpus and is preserved, not interpreted.
Each column contains a name, type ID, enum-reference string (possibly empty),
and description. Each row is enclosed by `0x0132183f` / `0x01321840`;
`0x01321842` ends the table.

| Type ID | Stored value |
| --- | --- |
| 1 | Signed 32-bit integer, including enum/boolean values |
| 2 | Length-prefixed GBK string |
| 3 | IEEE-754 32-bit float |

Only these types were observed. Unknown types, invalid strings, truncated
records, incorrect markers, and trailing data are errors, not guessed layouts.

| Entry in `database.cpk` | Enums | Tables | Rows |
| --- | ---: | ---: | ---: |
| `Pal4db.db` | 28 | 28 | 4,461 |
| `combatDb.db` | 0 | 1 | 229 |
| `shopdb.db` | 2 | 2 | 899 |

## Gameplay tables and IDs

| `Pal4db.db` table | Rows | Relevant fields |
| --- | ---: | --- |
| `Role` | 4 | `ROLE_ID`, `RA_NAME`, `RA_ICON`, `RA_MODEL`, `CA_*`, `EFE_*` |
| `UpgradeData` | 396 | `ROLE_ID`, `CA_LEVEL`, `CA_EXPERIENCE`, `CA_*`, `EFE_*` |
| `UpgradeParam` | 4 | Named per-character growth parameters |
| `Equip` | 188 | `ID`, `TYPE`, `EA_NAME`, descriptions, model/texture, price, level limits, stat modifiers |
| `EquipRelation` | 7 | `ID`, `CLASS`, `TYPE` |
| `Property` | 246 | `ID`, `PA_NAME`, descriptions, model/texture, category, target, use flags, price, attached skill |
| `Skill` | 700 | `ID`, `TYPE`, `TRIGER`, `FUNCTION`, nine float parameters, attached skill |
| `Prescription` | 150 | Recipe data; decoding does not imply crafting is implemented |
| `GameString` | 315 | UI strings, including save-page labels |

`shopdb.db` contains `ShopProperty` (39 rows) and `Good` (860 rows).
Its `GoodsType` enum distinguishes equipment (0), properties (1), and recipes
(2). Do not merge these namespaces solely on a display name.

### Characters and progression

| Runtime player slot | Database `ROLE_ID` | Character | `RA_MODEL` |
| ---: | ---: | --- | --- |
| 0 | 1001 | Yun Tianhe | `101` |
| 1 | 1002 | Han Lingsha | `103` |
| 2 | 1003 | Liu Mengli | `106` |
| 3 | 1004 | Murong Ziying | `105` |

`UpgradeData` has levels 1 through 99 for each role. Its level-one values
are **not the same as `Role`'s base values**. For role 1001, `Role` stores
`CA_MAX_HP=90`, whereas level-one `UpgradeData` stores `CA_MAX_HP=210`;
both store `CA_MAX_MP=30`. Do not add these together or select one silently.
The initial survey did not establish the native initialization/level-change
policy or experience interpretation. The follow-up native trace below resolves
initialization, explicit level assignment, and experience bounds for the
inspected executable. Combat progression and growth-parameter use are not yet
implemented.

Preserve separate base/progression/equipment contributions in the eventual
model. A stored field name establishes its data meaning, not the game's exact
calculation order or clamping policy.

### Inventory and equipment

Property IDs span 3000 through 3258, with gaps; equipment IDs span 3501
through 3688. Load the records rather than treating those ranges as validation.

`PropertyClass`: recovery 0, attack 1, support 2, material 3, story 4.
The corpus has 33, 32, 36, 112, and 33 records respectively.
`Property` explicitly stores four `ePT_*_CAN_USE` flags,
`CANUSE_IN_SYSUI`, `CANDROP`, `TARGET`, `PA_PRICE`, and `PA_ATTACHED_SKILL`.
Inventory availability is therefore not sufficient to permit use or sale.

`EquipType`: sword 0, dual swords 1, zither 2, head 3, body 4, feet 5,
accessory 6. `EquipRelation` maps types 0/1/2 to class 0, then types
3/4/5/6 to classes 1/2/3/4. The four `ePT_*_LV_LMT` columns hold
per-character level-limit values. Zero means no eligible level in examples
such as equipment 3501, but its full native handling still needs verification.
Equipment 3501 stores limits `[1, 0, 0, 1]`, price 300, and
`CA_PHYSICAL=10`. It is not a generic item usable by every character.

Property 3000 stores recovery category 0, friendly-single target 1,
price 30, system-use flag 1, and attached skill 7200.
Skill 7200 stores type 3 (battle/nonbattle mixed), function 9118,
parameters `[1, 0, 0, 2, 300, 0, 0, 0, 0]`, and attached skill 17062.
This is a verified link, **not yet a verified implementation of healing**:
function IDs, attribute selectors, parameter modes, and chained effects need
independent confirmation before an adventure-item dispatcher is written.
All nonzero property-to-skill references resolved in this corpus.

Every `PA_ICON` and `EA_ICON` field is empty. Matching 3D assets do exist:
property 3000 names model `DHA` / texture `DHA1`, found as
`DHA\DHA.dff` and `DHA\DHA1.png` in `palobject.cpk`; equipment 3501
names `WTA` / `WTA1`, found in `palweapon.cpk`. Do not invent an item-icon
filename scheme. Native preview composition still requires visual confirmation.

## Native UI asset map

The following paths are inside `gamedata\ui.cpk`, mounted by the existing
asset system beneath `gamedata\ui`. A full CEGUI runtime is not currently
implemented: loading a layout paints its static content, not live lists,
formatted editboxes, sliders, role selection, or gameplay actions.

| Layout under `layouts\` | Important named widgets |
| --- | --- |
| `sysToolBar.xml` | `Role`, `Property`, `Equipment`, `Magic`, `Forging`, `Task`, `System` |
| `frameToolbar.xml` | `btnClose` |
| `RoleStateWindow.xml` | Dynamic stat text/editboxes; compose with character selection |
| `RoleSelectorWindow.xml` | Character-selection composition |
| `PropertyWindow.xml` | `PropertyList`, `PropertyDescription`, `PropertyProp`, category buttons |
| `EquipmentWindow.xml` | `List`, `StaticDescription`, `StaticProperty`, `StaticAttr1..10`, `ImageRoleEquip1..6` |
| `ScenarioDialog.xml` | `ScenarioDialog`, `EditDialog`, `ImgClick`, `ImgPortrait` |
| `SelectDialog.xml` | `EditQuestion`, `StaticAnswer` |
| `CommonDialog.xml` | `BtYes`, `BtNo`, `BtOk` |
| `loadWindow.xml`, `savewindow.xml` | `List`, `BtnClose`, `BtnLoad0..9` |
| `SystemSetting.xml` | `BtnSaveData`, `BtnLoadData`, `BtnSystemSetting`, `BtnExit`, `ScroolAudio1`, `ScroolAudio2` |

Property categories use `NewProp`, `PropCure`, `Attack`, `Auxiliary`,
`PropMaterial`, and `PropScenario`. Equipment has `BtnEquipmentClass0..5`
and six equipped-item buttons; `ImageRoleEquip5` and `ImageRoleEquip6`
share the `gy0:tubiao5` image. Preserve six positions rather than inferring
one equipped item per five-value `EquipClass`. Exact slot/order behavior,
including accessory replacement, remains a runtime verification item.

Not every root is a fullscreen canvas: property/equipment content roots
are 800x536; `sysToolBar` is 804x604; dialog/save/load roots are 800x600.
Compose these in a shared fitted coordinate system rather than independently
stretching each root to the viewport.

`ScenarioDialog` uses `zhujiemian0:duihuakuang`, positioned at
`(0, 474)` with size `800x126`. Its `EditDialog` rectangle is
parent-relative `(38, 9, 695, 108)`, with line spacing 3 and text color
`FFFBFFD8`. `ImgClick` uses the `sanjiao` sequence; `ImgPortrait` has
rectangle `(0, 374, 199, 226)`. These are layout defaults, not proof that
the portrait never changes side during play.

Main menu/inventory imagery references sets including `gy0`, `kuang20`,
`jingquedianji0`, `zi0`, and `duihuakuang0`. Resolve the imageset's
declared name and image references; filenames such as `gy_0.imageset`
do not equal the set name.

| Font definition under `fonts\` | Declared name | File | Size |
| --- | --- | --- | ---: |
| `system.font` | `system` | `simsun.ttc` | 13 |
| `SystemBold.font` | `systemBold` | `SystemBold.ttf` | 13 |
| `Dialog_SIMSUN.font` | `dialog_simsun` | `kai.ttf` | 20 |

These are dynamic ideogram fonts with 800x600 native resolution and
autoscaling enabled. Game-owned fonts must remain external assets.
`GameString` IDs 205 through 214 contain the ten page ranges
`1-10` through `91-100`; the four-slot OpenPAL4 menu is an implementation
limit, not the native slot count.

## Compiled-script evidence

Sources are the matching modules from `script.cpk`, parsed with the existing
`ScriptModule` reader and instruction definitions. PCs below are offsets in
the decoded instruction stream, as shown by `csb_inspect --disasm`; they
are not offsets in the packed CPK or compressed CSB file.

For example:

```powershell
cargo run --release -p csb_inspect -- --root F:\PAL4 --file M01 --disasm func2004
cargo run --release -p csb_inspect -- --root F:\PAL4 --file Q01 --disasm func2001
```

Unlike the database inspector, `csb_inspect` currently builds through
`shared` and therefore requires engine/media build prerequisites.

| Module / function / PC | Observation in VM-pop argument order |
| --- | --- |
| `Q01 / func2001 / 0x1aa, 0x1c2` | `giAddPlayerEquip(0, 3586)`, then `(0, 3501)` |
| `M01 / func2004 / 0x5652` | `giPlayerInTeam(1, 0)` |
| `M01 / func2004 / 0x566e, 0x568a` | `giAddPlayerEquip(1, 3526)`, then `(1, 3604)` |
| `M01 / func2004 / 0x56a6` | `giSetPlayerLevel(1, 2)` |
| `M01 / func2004 / 0xa40c` | `giAddProperty(3101, 1, 0)` |
| `M01 / func2004 / 0xa42c` | `giDelProperty(3241, 1, 0)` |
| `Q02 / func5001 / 0x2fc` | `giAddEquipment(3671, 1)` |
| `Q04 / func5003 / 0x2f8` | `giRemoveEquipment(3577, 1)` |
| `Q03 / func5008 / 0x34c` | `giPlayerSetAttr(-1, -1, 100)` |

The third property argument is **not always 1**, contrary to the current
`add_property` implementation comment. Both team functions likewise appear
with second argument 0 and 1. Do not equate that flag to membership itself:
the function name already distinguishes entry/exit. Their flag meanings
(presentation, persistence, formation, or another concern) are unverified.
The seven `giPlayerSetAttr` call sites all use `(-1, -1, 100)`;
that does not establish a general `(player, attribute, value)` signature.

### Runtime menu IDs are not established by the database enum

`Pal4db.db`'s enum named `UI` labels 3 as the item system and 5 as
magic/special skills. However, `M01 / func2004` does this:

- At `0x6128`, `giGrantSystemUi(3, 1)`.
- At `0x613c..0x619c`, disables IDs 0, 1, 2, 5, and 6.
- At `0x61b0`, `giOpenSystemUi(3)`.
- At `0x61bc`, checks `giCheckMagicMastered`.
- On failure, opens ID 3 again at `0x62a8` and loops.
- At `0x638c..0x63fc`, restores IDs 0, 1, 2, 5, and 6.

`Q01 / func2001 / 0x120` separately calls `giGrantSystemUi(4, 0)`.
Thus ID 3 is strongly associated with the magic-learning tutorial,
not evidence that runtime ID 3 should open inventory. Keep the database's
descriptive enum and the runtime menu dispatch mapping separate until verified.
Opening/closing the tutorial menu must preserve the surrounding VM continuation.

### Dialog argument-reading caution

`M10 / func7020 / 0x24a` supplies a string plus two float values
`0.5, 0.5` to `giShowCommonDialog`; `M02 / func1003 / 0x1d8`
supplies one string to `giShowSelectDialog`. Their current argument counts
match these examples; their native presenters and waiting continuations are
implemented in the dialog work below.
`Set4 <local-slot>; GetObjRef 0` replaces a stack placeholder with a
string reference; it does **not** add another argument. Counting those
instructions as two pushes produces a false signature mismatch.

## Boundaries for implementation

The verified inputs above support a data-backed inventory/catalog and explicit
character/equipment models. Before committing native gameplay rules, resolve:

- The authoritative initialization/level-change stats and experience policy.
- Runtime menu IDs, actual unlock persistence, and input/pause behavior.
- `giPlayerSetAttr` sentinels and the ignored property/team flags.
- Equipment transfer/replacement rules, two accessory positions, and stack caps.
- Skill function/parameter semantics for recovery, revival, and conditions.
- Native 3D item previews, font metrics, selection behavior, and save-list rows.

No native-game interaction capture or screenshot comparison was performed in
the initial survey. Static layouts establish controls and geometry, not click behavior,
timing, calculation formulas, or full visual parity. Phase-two state work
must preserve unresolved fields instead of converting hypotheses into rules.

## Follow-up native-state trace

The installed `pal4.exe` has SHA-256
`ed168442c54f1f48332dcb25986c3de85a64c5aef423cdcc61aae2845bb8beee`.
Its on-disk executable is packed. The game was launched normally, and only
its own main executable mapping was read with `ReadProcessMemory` after
initialization. No game memory was modified, no protection was patched, and
the pre-existing analysis database was not consulted. The original save files
were not loaded into the reimplementation or overwritten.

Addresses below are virtual addresses in that executable at image base
`0x00400000`, not portable offsets or assumed signatures for other releases.
AngelScript registration records connect the public script declarations to
their native callbacks; the trace follows those callbacks into state methods.
This establishes implementation behavior for this binary, not a complete
combat model or a visual-parity result.

| Native path | Verified behavior |
| --- | --- |
| `giNewGame` callback `0x005d2180` -> `0x00440a60` / `0x00440b70` -> character reset `0x0043e470` | Four character records are prepared from `Role`; reset then calls the progression setter with level 1. Player zero is enabled as the initial party member. |
| `giSetPlayerLevel` callback `0x005d42d0` -> `0x00580800` -> `0x0057cde0` | Negative player IDs are ignored, not mapped to leader. Valid explicit levels are 1..99. `UpgradeData` is selected by `ROLE_ID=1001+slot` and level, replacing the progression stat block rather than adding `Role` stats. Existing elemental affinities are preserved; equipment contributions are recomputed, then HP/MP are filled. Tianhe therefore starts at 210 HP and 30 MP. |
| Experience helpers `0x004e97f0` / `0x004e96b0` | On explicit level assignment, existing cumulative EXP is clamped between the preceding level's `CA_EXPERIENCE` (zero at level one) and the current level's value minus one. The database value is not the character's initial EXP. |
| `giPlayerSetAttr` callback `0x005d4060` | First argument <0 targets all four characters, including those outside the party. Second argument 0 selects HP, 1 selects MP, -1 selects both; other selectors do nothing. Third argument is percentage of the effective maximum, converted to an integer and clamped by the resource setter. |
| `giSetFullHP` / `giSetFullMP` callbacks `0x005d4610` / `0x005d4660` | Restore every current party member, not only the leader. Non-party characters are unchanged. |
| `giAddPlayerEquip` callback `0x005d4350` -> `0x004c3d20` / `0x0042e5e0` | Creates a new equipment instance and writes its instance ID into a character position. It does not consume a backpack copy or use the menu's level eligibility path. Replaced instances remain owned and become available in the backpack. Negative player IDs are ignored. |
| Position selection `0x0042e540` | Weapon/head/body/feet occupy positions 0..3. An accessory uses position 4 if empty, otherwise 5 if empty, otherwise replaces position 4. Two copies of the same equipment definition can occupy both accessory positions because native state stores instance IDs, not definition IDs. |
| Menu eligibility `0x00450806..0x0045082d`, replacement `0x0044f970` | The character-specific level limit must be positive and no greater than the character's level. Menu equipping writes an existing owned instance into the selected position, leaving the replaced instance owned but unequipped. The foundation exposes a validated backpack-to-equipped transaction separately from script grants. |
| Recalculation `0x0043ecc0` -> `0x0042e630` / `0x004ce900` | Copy base stats, add equipped-instance integer/rate modifiers, then apply active effects and constrain resources. The current foundation implements unmodified database equipment contributions; forging, injected equipment skills, and combat status effects are not implemented. |
| `giAddProperty` / `giDelProperty` callbacks `0x005d3840` / `0x005d3970` | Third argument is a boolean controlling acquisition/removal notification, not persistence. The inventory mutation happens before that branch. Negative amounts reverse add/remove direction. |
| Property storage `0x004c6860` / `0x004c6a30` | A property stack is capped at 99, for both new and existing stacks; removal deletes exhausted stacks. |
| `giAddEquipment` / `giRemoveEquipment` callbacks `0x005d4440` / `0x005d75a0` | Second argument is also a notification boolean. False must not reverse or suppress the mutation. Add creates one instance; remove selects one matching unequipped instance, leaving equipped copies alone. |

`GameplayCatalog` loads metadata and all numeric `CA_*` / `EFE_*` contributions
from the mounted database. The persistent model keeps progression/base and
effective contributions separate, represents six equipped positions, and
keeps backpack counts separate from script-equipped grants. Save JSON includes
these fields; this schema change intentionally has no legacy-save migration.

The phase-two state work did not expose a menu or implement item effects.
The phase-three slice below adds those interfaces for verified recovery forms.
Standalone unequip interactions, forged instance properties, and general
attached-skill/status-effect handling remain unimplemented.

Run the original-data integration check without committing extracted data:

```powershell
$env:PAL4_ASSET_ROOT = 'F:\PAL4'
cargo test --release -p shared --test pal4_gameplay_data -- --ignored
```

A live agent-driven check also reached the idle Q01 opening with Tianhe at
210/30 HP/MP, verified the original opening's equipment grants (3501 and 3586)
in a newly written temporary save, and reloaded that save with identical party
resources. The temporary slot was removed afterwards; no existing slot was
overwritten. This is a state/persistence check, not native UI parity.

## Phase-three gameplay menu

The functional native Rust menu is `yaobow\shared\src\openpal4\game_menu.rs`.
It reads and mutates the authoritative session through `IPal4MenuState`;
there is no separate script-owned inventory or stat model. The former authored
Protosept menu is retained only as a parity fixture under
`yaobow\yaobow\tests\fixtures\openpal4`; it is not shipped or loaded by the
application. Escape opens/closes
the menu during free movement. Inside the menu, 1/2/3 select status/items/
equipment, Q/E change the equipment party member, arrows select items/change pages, and
Space confirms a supported use/equip action. Mouse controls use press/release
latching in a shared letterboxed 800x600 coordinate system.

Native runtime menu IDs were verified independently of the database `UI` enum:

| Runtime ID | Menu |
| --- | --- |
| 0 | Status |
| 1 | Properties/inventory |
| 2 | Equipment |
| 3 | Magic |
| 4 | Forging |
| 5 | Quests |
| 6 | System |

`giOpenSystemUi` at `0x005d60b0` sends `ID+1` to the toolbar dispatcher
at `0x00482a20`; the toolbar's widget references establish the mapping.
`giGrantSystemUi` at `0x005d6080` changes flag `8+ID`; initialization
`0x005c1b40` enables these flags by default. Unlocks are now saved.
Only the first three tabs are implemented. Unsupported script-open requests
log a warning instead of displaying the wrong menu or suspending indefinitely.
Supported script-open requests yield until the menu closes. Menu dismissal
does not alter a cutscene's persistent control lock.

Recovery is decoded from `Skill`, not hardcoded item IDs. Native function
9118 dispatches to `0x0057fbe0`; parameter groups 4/5/6 and 7/8/9 describe
attribute, amount and mode. Attribute 2 is current HP and 6 is current MP
(registrations at `0x005808d0` onward). Helper `0x005806f0` establishes mode
0 as an additive value and mode 4 as an effective-maximum multiplier.
Function 9132 dispatches to visual-effect callback `0x005803c0`, so the
common attached skill 17062 adds no character-stat mutation.

The supported subset requires an immediate, deterministic, nonbattle-compatible
recovery chain, only HP/MP restoration, and no unknown status/mutex effects.
It honors property menu-use/character flags and friendly-single/party targets,
does not revive, and consumes one item only after a supported state change.
Unsupported chains and no-op/full-resource actions are conservatively disabled;
this is not a claim that every native item-use rejection rule is reproduced.
Visual effects are not played by the menu yet.

The initial functional layout used custom controls over the original
status/property/equipment artwork. The native composition increment below
replaces that opaque overlay.
Item icon fields are empty in the inspected database; per-item icons are not
fabricated. The model-preview increment below renders original 3D assets
instead. Native preview orientation and animation are described below.

Validation includes recorded-host p7 keyboard/mouse interactions, disabled tabs,
cutscene-lock preservation, and original-data single/party recovery tests.
A live Q01 test loaded an isolated temporary save fixture with low HP and owned
items, opened the menu, verified held movement was blocked, consumed property
3000 once, equipped head item 3558, saved and reloaded the results, and verified
the menu closed after reload. The fixture slot was removed; existing slots
were not overwritten. Original chest/reward route validation remains phase six.

### Native portrait entry and menu composition

The exploration HUD now paints the original upper-right `portrait.xml`
`BtnSystem` entry at native `(715,15,68,68)`. Clicking and releasing it opens
the gameplay menu; it is hidden while cutscene/script control prevents opening.
Portrait variants follow the current leader. The HUD uses background image
draws without an invisible fullscreen input-capturing window.

The menu composes `RoleStateWindow.xml` / `PropertyWindow.xml` /
`EquipmentWindow.xml`, `sysToolBar.xml`, `frameToolbar.xml`, and `gameInfo.xml`
on the same fitted 800x600 canvas. Original normal/hover/pressed/disabled art
drives the bottom tabs, right-side categories and close control. Live stats,
resource gauges, quantities, descriptions and equipped names are painted into
their declared native widgets, rather than into a custom panel over the art.
The right-side frame is drawn behind content/category buttons. Unsupported
toolbar tabs remain disabled. The model previews described below now fill the
empty preview region. Native hover sequences and preview rotation are implemented;
decorative particle effects are outside this menu-state/UI slice.

The native close button resolves to `(754,554,40,40)`: its layout root already
contributes `(695,165)`. The shared layout handle now exposes cached absolute
widget bounds and parent IDs, and applies the root offset only once.
Background-only frame widgets (`BackgroundImage` / `olBackgroundImage`) also
produce draw commands. Named image replacement reuses each layout's uploaded
imagesets for leader and party portrait variants.

Keyboard controls remain available. Item rows open actions on completed clicks
or Enter; Space remains a direct-action convenience. Up/Down browse rows and
the wheel scrolls continuously. Property Left/Right page the list; equipment
Left/Right act only in header focus. Up from equipment row zero enters that
focus, Down returns to row zero, and header Enter is inert. Equipment header
arrows / Q/E also change the selected party member.
Tab toggles equipped-name navigation when a nonweapon slot is occupied.
Its arrow keys and Enter follow the original index behavior documented below,
including the feet/first-accessory mismatch.
The property screen has category-title artwork and no character controls.
The first category is the native recent-items view, not an all-items alias.
Rage now reads the saved current resource and drives the native gauge.
Playtime uses the session clocks described below.

Recorded-host regressions cover portrait opening, disabled native tabs,
release-outside cancellation, native close/input isolation and item double-click.
Portrait/close geometry is exercised at 800x600, widescreen and 2x coordinates.
A live asset-backed check captured the
HUD/status/inventory/equipment composition and repeated use/equip/save/reload
through keyboard controls. The initial pointer checks used production p7
hit-testing with injected coordinates. Subsequent dialog validation corrected
the Windows automation to select the actual, nonzero-client-area game window
and use DPI-aware coordinates, enabling physical OS mouse input.

### Completed native menu polish

Property acquisition at `0x004c6860` maintains six recent stack references:
an existing stack is moved to the newest end even when already capped at 99.
Exhausting a stack removes its reference (`0x004c6a30`). The menu shows recent
owned properties newest-first; ordinary categories still include older stock.
Equipment creation (`0x004c3d20`, recent-list handling at `0x004c3e0a`) similarly
retains six acquisition instances, not six distinct definitions. Bounded
acquisition IDs and equipped-slot associations preserve that distinction when
identical old backpack copies coexist with newly equipped copies. Transfers
do not masquerade as new grants. Recency and slot associations are saved.
The existing plain-equipment rows remain grouped by database definition;
forged per-instance modifiers are not introduced here.

Current rage is distinct from `CA_ADDITIONAL_RAGE`. Native initialization
`0x004c80f0` clears the resource array; attribute setter `0x0043fd90`
(rage branch `0x0043fe1c`) constrains index 8 to 0..100. New characters start
at zero, and status text/gauges read this saved resource. Level/equipment
recalculation preserves it within bounds. `giSetFullRage` now restores only
current party members, matching the native loop at `0x005d7ef0`. This is not
a new combat simulation or an invented rage value derived from level data.

`HoverSegImage` animations use the shipped `.seqimage` frames and durations,
sharing the same parser as dialog indicators. The layout handle uploads any
additional frame atlases at construction and samples hover imagery through
`set_animation_time`; rendering never uploads textures mid-frame. Native
`olSelectedImage` is separate from `olPushedImage`, so selected categories and
tabs no longer use a permanently pressed image. Disabled/pressed/hover states
retain their original artwork.

Native property setup `0x00472f70` and equipment setup around `0x0048c8e0`
apply a 30-degree X tilt, initial 10-degree Y orientation, and animated
Y velocity 50 degrees/second. `0x004440a0` stores the enabled rotation vector;
`0x00443f30` integrates it against elapsed time. The existing fitted preview
now reproduces this orientation/spin while retaining manual drag rotation.
Changing selection or reopening resets the preview's initial orientation.

Focused state/recorded-host tests cover acquisition caps, re-grants, exhaustion,
duplicate-equipment ownership, transfer behavior, rage persistence and native
UI text. Original-asset checks resolve all menu hover frames and selected art.
Live Q01 checks use OS mouse input for portrait opening, tabs/categories,
double-click use/equip, preview dragging and closing. They verify real hover
frames, rotating previews, rage/recency save-reload and 1600x900 preview resizing.
The live movement check also caught a missing session binding in staged scene
swaps; that path now binds the same context as synchronous loads, preventing
WASD from leaking through an open menu after loading. Temporary slots are removed
without changing existing saves.

### Native save previews and slot details

Read-only inspection of the original initialized PAL4 executable establishes
that screenshots/details belong inside each **601x91 save row**, not a separate
bottom preview panel. Row construction at `0x004b1ab0` selects `kuang0:kuang21`
for empty rows, `kuang20:kuang21` for populated rows, and
`gy0:xuanzhekuang2` for selection. Painting at `0x004b1f20` places the screenshot
at row-local `(495,7)..(593,82)`: **98x75 pixels**, matching the shipped
`save/0.png`. Title setup (`0x00447099..0x00447100`) and System setup
(`0x0047e16c..0x0047e205`) hide/reparent the `ImgSelectMask`/`StaticSelectMask`
and `ImgDataMask`/`StaticDataMask` templates; they are not fixed preview widgets.
These observations use original local binary/assets only.

The story-detail painter (`0x004b24fa..0x004b2575`) chooses the last
`StoryDesc.ID <= saved MVar`; it does not derive a chapter from quest percentage.
The original save header/serialized `MVar` agree on 10600 for the inspected
slot, selecting the 10500 story entry. The engine maps MVar to shared global 0.
`StoryDesc.CHAPTER`/`MEMO` and `Scene.NAME`, keyed by `SCENE`/`SECTION`, now supply
localized row details alongside saved leader level and elapsed playtime.
Missing metadata falls back to scene/block and progress without inventing a
chapter.

System and title browsers share the native row presenter, selected-row artwork,
leader portrait, details and screenshot. Ten page groups retain the 100-slot
range, with four visible rows and original `gy0` scroll arrows. Keyboard
selection scrolls into view; mouse scrolling does not get undone on idle ticks.
A completed click on a different row selects it without executing a save/load;
activation of the selected row retains the existing action/confirmation flow.
Exact original double-click timing and multi-member portrait composition are
not claimed here.

The thumbnail is an optional PNG inside the atomically published save JSON, so
progress and preview cannot disagree through separately updated sidecars.
Opening a menu freezes the last clean gameplay frame; saving while it remains
open reuses that image rather than capturing the menu. Loading/scene handoff,
movies, script locks and debug-overlay frames cannot supply a new clean preview.
No available frame means no preview, not a failed save. Missing/corrupt/wrong-size
PNG data leaves otherwise valid progress readable. Snapshot-owned sprites keep
texture handles alive across browsing/refresh. The uploader is obtained before
UI painting and queues pixels without borrowing the busy texture cache.
Title artwork and rows use the same draw layer, avoiding native panel images
covering the preview.

Focused tests cover PNG crop/dimensions/limits, metadata predecessor lookup,
corrupt-image fallback, atomic refresh, saved details and keyboard/arrow/wheel
scrolling. Original-asset checks verify localized Q01 and the 10600 story lookup.
Release live checks use app-local agent input and temporary slots 96/100:
title row selection/load, visibly rendered thumbnails, last-slot browsing,
overwrite cancellation, native save/refresh and reload all pass. The saved
thumbnail contains gameplay rather than an open menu. Temporary saves are
removed; existing user slots are not modified.

### Native dialogs and playtime

PAL4's existing Rust VM continuation/presenter boundary now draws the original
`ScenarioDialog.xml`, `CommonDialog.xml` and `SelectDialog.xml` artwork.
No new script bridge is needed for per-character dialog layout. Atlas lookup
reuses the shared internal-name index: names such as `duihuakuang0` and
`kuang20` are not their `.imageset` filenames. Atlas sprites are retained by
the app-lifetime asset loader, including the frame that dismisses a prompt.
Common-message frames use their nine-slice borders rather than stretching
the center image over the whole panel.

All dialog sprites reuse the shared half-texel-inset atlas UV calculation,
including one-texel slice axes and mirrored portraits. The scenario background
is an 800x2 atlas strip stretched to 800x126: sampling its cell boundaries
blended adjacent HUD pixels into colored bands. Whole-texture sampler clamping
does not isolate atlas cells; inset UVs fix both those bands and nine-slice seams.

Scenario text uses the native 20-pixel font size, three-pixel line spacing,
pale default color, portrait position and click indicator. Measured colored
glyphs wrap and page inside the text rectangle, reserving room for an active
left/right portrait. System/selection text uses the shipped `systemBold`
size of 13. Source-layout placeholder text is never shown. Normal colors come
from each text widget's `NormalTextColour`, falling back to CEGUI's inherited
opaque white. In particular, common messages use white, not the selection
question's black. Explicit markup colors are preserved.

The original `OIRAMLOOK.dll` exports establish the rich-text palette, not a
palette inside layout `TextColours`: `XmlColourLabelProcessor::elementStart`
at preferred VA `0x10007ab0` maps `dc0` to the widget default and `dc1`/`dc2`/
`dc3` to opaque red/green/blue. Initializers at `0x100076a0`, `0x100076d0`,
and `0x10007700` establish those RGB values. Native `<br/>` is a real line
break in both rendering and agent text; a break already present after a
speaker colon does not add another blank line. The inherited white default
is initialized by `CEGUIBase.dll`'s `MultiLineEditbox` constructor at preferred
VA `0x1007fc60` (normal color at offset `0x4f8`).

Common messages now wait for acknowledgement; selection/confirmation calls
wait for a real choice. Space/gamepad confirm and directional navigation are
supported, with press/release-latched mouse buttons. Opening/closing input
cannot leak into player movement, and modal input blocking does not freeze
the VM continuation or overwrite the persistent cutscene lock. Agent choices
remain 1-based externally, with the established 0-based select / 1-based
common VM results. Fast-forward skips narration but not plot decisions.
The 0-based default-selection callback is honored (M02 `func1003` explicitly
selects its third, cancel option with value 2). Moving the pointer transfers
the highlight instead of leaving both the old keyboard/default row and the
hovered row highlighted.

Narration reveals progressively. The original game's calls at `0x005bae1b`,
`0x005def36`, and `0x005df228` pass 0.1 seconds to the scenario presenter
`0x004b78c0`. `OIRAMLOOK.dll`'s `OLSDialogEditbox::updateSelf` at preferred
VA `0x100b8ab0` advances once after that interval and clears its timer rather
than batching glyphs after a slow frame. Confirming unfinished text reveals
the current page without dismissing it; a subsequent confirmation advances
or closes it, following the native quick-page mouse behavior at `0x100b8b10`.
The click indicator reads `SegImage`'s actual `.seqimage` file rather than
guessing frames from a name prefix. The shipped `sanjiao.seqimage` specifies
two images, 0.2 seconds each, looping indefinitely.

The original `gameInfo.xml` labels establish `staticTimeInfo` as accumulated
time and `staticGameTimeInfo` as the current session's time. Both now display
HH:MM:SS from active simulation-frame time, including menus and cutscenes.
Agent pause adds no time; stepping adds the requested step duration; fast-forward
does not multiply the clock. Accumulated time is saved/restored with progress.
The current session clock is not rewound by loading another save, and starts
at zero on a new playthrough/session. Old-save migration is not introduced.

Validation covers colored paging, modal input/reset behavior, result/default
indices, clock persistence and recorded-host menu text. Original-asset checks
resolve the shipped dialog layouts and atlas references. Live Q01 captures
verify native narration/portraits; M02 `func1003` verifies the three-option
prompt, Space selecting its declared cancel default, explicit agent choices,
and waiting through fast-forward/invalid choices. A live menu check also
verified that pause adds no time and 60 steps at 0.1 seconds add exactly six
saved seconds. Temporary slots were removed without overwriting existing saves.
Completion checks exercised physical OS mouse hover, release-outside
cancellation and third-choice selection in M02. M10 block `10`'s `tip` trigger
(`func7020`) verified a native common-message frame, readable white text,
physical acknowledgement, and resizing/clicking at 1600x900. Live Q01 captures
verified progressive glyphs, reveal-before-dismiss, both animated click frames,
and subsequent script continuation. Menu/3D-preview pointer and resize checks
remain tracked separately from this completed dialog slice.

### Original item/equipment model previews

The left preview area now renders the selected property's/equipment's actual
`PA_MODEL` / `EA_MODEL` with its database-selected texture. Weapons resolve in
`PALWeapon`; armor/accessories can resolve in `PALObject`. The equipment page
falls back to the currently equipped weapon when its backpack list is empty.
The existing native character portrait is preserved; no extra 3D character
panel is invented.

Preview geometry is read from the original DFF, with material texture names
rewritten on the parsed copy before mesh creation. Namespaced texture-store
keys include model path and selected skin, so shared meshes such as DHA
(properties 3000/3004/3006) and WTA (equipment 3501/3503) cannot retain another
item's pixels. Untextured `hook_*` attachment-marker atomics are excluded from
the preview without deleting their frames or changing the gameplay loader.
Original archive/model files are never modified.

The preview uses a private scene and the existing engine offscreen-render
target path, with an opt-in transparent clear color (editor targets retain
their opaque default). Camera framing fits transformed render-object bounds
and target aspect, rather than assuming a model is centered at the origin.
Framing remains fitted to model bounds rather than copying the original fixed
preview world's geometry; orientation and angular velocity match the native
setup documented above.

The image is clipped between the native left class strip, list panel and
toolbar/portrait boundaries. Drag inside it to rotate. Resolutions are bounded
to 1024 pixels on the longest side while preserving aspect. Model/target work
runs during director update; script-side rendering only queues the request and
samples a ready texture. Missing models log once per selection rather than
retrying every frame or displaying a fabricated substitute.

UI painting precedes director update in `CoreRadianceEngine`. A tab/key change
can therefore retire a target *after* that frame's imgui draw list referenced
it. Retired previews retain their scene, target and descriptor for three
frames before destruction; the texture cache's delayed com-ID eviction alone
does not retain an external target's backend descriptor.

Validation covers original model/skin lookup, camera/extent calculations,
preview-enabled p7 behavior and a live temporary-save fixture. Live checks
switch DHA/WTA texture variants, preview armor, repeatedly
close/reopen, equip an item, restore a save, and exercise the equipped-weapon
fallback. Transparent composition and original model imagery are captured in
session screenshots, not committed as game assets.
The original resize attempt targeted a helper window. Follow-up validation
selects the nonzero-client game HWND and confirms live model-preview resizing
to 1600x900, including save/reload and drag rotation without descriptor errors.

### Native System menu and save/load

The System toolbar entry uses the shipped `SystemSetting.xml` and
`CommonDialog.xml` artwork. `SaveWindow0` and `BtnData0..9` define 100 slots,
ten per page; the title load screen now pages the same range. Rows distinguish
empty, readable, and corrupt/unreadable saves and show scene/block, leader
level, and accumulated playtime. Debug hotkeys still address slots 1–4.
Save previews and battle-specific settings are not fabricated.

Overwrite, load, return-to-title, and quit require an explicit native checkmark
click. Escape cancels the top modal without closing the menu; Space/Enter
does not accept a destructive default. Pending operations and modal/slider
capture block toolbar/close click-through. Music and sound sliders update
separate mixer channels (sound includes voice and spatial ambience), persist
on release, and retain the existing global master gain. Escape during a drag
restores its original gain. The shared mixer preserves PAL3's existing API.

System actions are queued and drained from app pre-update, outside UI/VM
borrows, including launches without an agent server. Saves serialize and sync
a sibling temporary file before publishing; errors remain visible and do not
silently replace the old slot. In-game loads stage the replacement scene under
the loading overlay before applying saved state/globals. The outgoing scene
stays loaded until commit: `pop_scene()` unloads and clears its entities, so
pushing it back after a failed stage is not a valid rollback.

Focused tests cover paging, slot classification, confirmations, input capture,
volume isolation/persistence errors, single-flight gating, and save publication
failure. Live original-asset checks use isolated saves/configuration to exercise
creation, overwrite cancel/accept, successful position restoration, failed
scene loading with the original world still rendered, unwritable destinations,
audio persistence, and return-to-title. Existing user saves are not overwritten.

#### Native audio-slider artwork

The owned `SystemSetting.xml` places `ScroolAudio1` at (254,38), size
323x38, and `ScroolAudio2` at (255,76), also 323x38. Both use a
transparent `gy0:touming` container and `gy0:huakuai` /
`gy0:huakuai2` normal/highlight thumb images. These images are 25x38
in the shipped 800x600-auto-scaled `gy_0.imageset`. The tapered tracks
already belong to the authored background; an extra filled line is not
part of the widget.

Oiram `OLSlider::refreshThumb` at RVA `0x00100860..0x001008a4`
sets the thumb height to its whole parent height and its absolute width
to the normal image width. `updateThumb` at `0x00100b30` uses the
parent-minus-thumb width for travel and reverses the slider value.
The game's System initialization at `0x004807d7..0x00480811` passes
`1-gain` to CEGUI's `Slider::setCurrentValue`, so the visible thumb
still moves right as gain increases. Its native-canvas left edge is
`slider_x+gain*(slider_width-25)`.

`OLSliderThumb::drawNormal` at `0x00102d10` and `drawHover` at
`0x00102da0` draw their respective images over the full thumb rectangle.
The pushed renderer at `0x000459c0` dispatches through the thumb's
hover-renderer vtable slot, retaining the highlight during a captured
drag even outside the widget. The p7 System screen now preserves these
dimensions, travel and normal/hover/pushed artwork. Modal blocking
suppresses underlying hover. The synthetic filled track was removed.

Both focused audio-menu tests pass: the new 1x/1.5x/2x recording regression
covers minimum/midpoint/maximum positions, full-height imagery, hover only
over the thumb, outside-widget captured highlighting, cancellation,
modal suppression, no extra filled track and unchanged canonical gameplay
state. The existing independent-gain, clamping, capture and persistence-error
regression also passes. Affected all-target checks, binary build, formatting
and whitespace checks pass. Owned original-asset PID 97085 at 2560x1782
verified both sliders' normal, hover, dragged-to-minimum and Escape-restored
artwork without persisting an audio change. All ten user saves, fixture 96
and the isolated audio configuration remained hash-identical; party,
inventory and money were unchanged. The process, helper, fixture,
configuration and credentials were removed; screenshots and logs remain.

That artwork slice did not certify native slider input semantics.
The pointer follow-up below replaces direct-position dragging and verifies
track/wheel steps. Arrow controls for the supported sliders are implemented
below, followed by entry/reentry focus; complete mixed-pointer focus
presentation and native commit timing remain open.
That artwork slice did not certify System typography or endpoint captions;
the authored Settings-label follow-up below removes the fabricated overlays.
Unsupported settings remain outside this change.

#### Native audio-pointer gestures

CEGUIBase `Thumb::onMouseButtonDown` at RVA `0x000a9030` captures
the pointer's position within the thumb into fields `+0x778/+0x77c`.
`onMouseMove` subtracts that grab offset at `0x000a8e3c` before
clamping and publishing a new position. Pressing anywhere in the thumb
must therefore preserve the gain, not jump to the pointer divided by
the whole 323-pixel slider width. The p7 control now retains this offset
and uses the actual 298-pixel thumb travel. A final pointer movement
on the release frame is included. Captured motion outside the slider
clamps to either endpoint.

The base `Slider` constructor initializes `d_clickStep` (`+0x4b8`)
to 0.01 at `0x00093916`. `onMouseButtonDown` at `0x00093d30`
uses the direction from Oiram `OLSlider::getAdjustDirectionFromPoint`
(`0x00100c30`) to adjust that single step. A click left/right of the
thumb decreases/increases gain by 1%; holding the track neither starts
a thumb drag nor follows the pointer or repeats the step. The exact
right edge returns direction zero. `Slider::onMouseWheel` at
`0x00093d90` subtracts `clickStep*wheel_delta` from its reversed
stored value, so positive wheel motion increases gain by
`0.01*delta`, including fractional deltas.

The p7 renderer now distinguishes track gestures from thumb dragging,
including their pressed artwork, and handles wheel input only over the
relevant slider and outside a modal/captured gesture. Existing capture,
Escape rollback, independent gains and explicit persistence-error feedback
remain. Completed pointer gestures and wheel input use the existing
configuration writer; this does not establish original config commit timing.

All four focused audio-menu tests pass. Two new 1x/1.5x/2x regressions
cover left/center/right thumb grabs without jumps, exact travel deltas,
release-frame motion, endpoint clamping, outside capture and cancellation,
single track steps without held repeat/drag artwork, signed/fractional
wheel increments, modal/outside-wheel suppression and unchanged canonical
gameplay state. A logically held track gesture also must not attempt
persistence in the recording test. The existing artwork and
gain/clamp/capture/persistence-error tests pass. Affected all-target checks,
binary build, formatting and whitespace checks pass.

Owned original-asset PID 98347 at 2560x1782 verified no-jump grabbing,
drag/release, sound-drag cancellation, single left/right track increments,
fractional wheel changes, clamping, outside-wheel no-op, and persisted
independent gains in an isolated configuration. The requested 0.7 drag
lands at 0.69998646 through the real fractional-coordinate input path;
subsequent 1% and 2.5%-wheel deltas were checked against that measured
baseline rather than rounding it to 0.7. Both gains were restored to 0.5
before cleanup. All ten user saves, the real user configuration and
fixture 96 remained hash-identical; party, inventory and money were
unchanged. Only the owned audio configuration was intentionally written.
All owned processes, helper, fixture, configuration and credentials were
removed; screenshots and logs, including earlier helper failures, remain.

The first live helper's exact-0.7 assertion was too strict for real
coordinate conversion. A later pre-release-config assertion also observed
publication before the helper's explicit release; the final live check
certifies completed-gesture values, not publication timing. That live
input/publication lifecycle remains a follow-up despite the logically
held recording test passing. Native keyboard handlers
`0x00481add..0x00481b52` use a separate 0.1 step (constant at
`0x00842e50`), not the pointer's 0.01. The supported-slider arrow
follow-up is below; transitions to unsupported settings remain gated.

#### Supported audio-slider arrow controls

The original System settings-activation routine initializes the keyboard controller's
slider pointer to music at `0x0047f50e..0x0047f51d`.
Handler `0x004818f0` keeps Up at the first music slider, moves sound
back to music (`0x00481941..0x00481979`), and moves Down from music
to sound (`0x004819f8..0x00481a38`). Its Left/Right branches
`0x00481add..0x00481b52` add/subtract the separate 0.1 constant
from the reversed slider value. Thus these keys change the selected
channel's gain by 10%, not the pointer's 1%.

The p7 System settings screen now starts with music as its logical audio
focus. Up/Down choose the two supported sliders without wrapping;
Left/Right adjust only that channel, clamp to 0..1, and surface explicit
configuration-save failures. Focus changes and clamped no-op adjustments
do not write configuration. This first keyboard slice enabled the thumb
highlight after an arrow; the activation follow-up below restores its
immediate appearance on entry. Captured pointer gestures, modals and pending
actions block these keys. Other System modes retain their existing key
handling rather than changing a hidden audio channel.

Native Down from sound enters the other settings-control graph. Those
controls are not implemented/visible here, so Down is deliberately clamped
to the final supported slider instead of focusing an invisible control.
At this stage the pointer-only idle presentation was preserved until
keyboard use. The initial-activation limitation is resolved below;
complete mixed-pointer hover behavior, held-key repeat, unsupported-control
navigation and original gain/config commit/cancel timing remain open.

All five focused audio-menu tests pass. The new 1x/1.5x/2x regression
covers focus/10%-step isolation, endpoint no-ops, highlight and modal
suppression, captured-drag key blocking/cancellation, other-mode isolation
and unchanged canonical gameplay state; all four pointer/artwork/persistence
regressions also pass. Affected all-target checks, binary build, formatting
and whitespace checks pass.

Owned original-asset PID 99564 at 2560x1782 verified named arrow
down/up events, music/sound selection and visible focus, independent
persisted 0.1 gain changes, no configuration write for focus-only changes,
the supported bottom clamp, captured-drag key blocking and cancellation,
and no audio changes from load-mode arrows. Both isolated gains were
restored to 0.5. All ten user saves, the real user configuration and
fixture 96 remained hash-identical; party, inventory and money were
unchanged. Only the owned audio configuration was intentionally written.
The process, helper, fixture, configuration and credentials were removed;
screenshots and logs remain in session artifacts.

#### Audio focus on Settings entry and reentry

The original Settings action at `0x00480d40` calls the entry routine
`0x00480d50`, which invokes `0x0047f4c0` at `0x00480d79` and displays
the `xitongsheding` title. That activation routine, not just the System
constructor, resets the focused slider to music (`0x0047f50e..0x0047f51d`)
and registers the settings controller at object `+0x40`
(`0x0047f532..0x0047f543`). Its constructor assigns vtable `0x00844be0`
at `0x0047d871`. Controller registration `0x004ae650` immediately
calls virtual slot `+0x0c` (including `0x004ae7f7..0x004ae7f9`),
which resolves to `0x00481be0`. That feedback routine clears the other
control hover flags and sets the focused slider thumb's `+0x4b1` flag.
Thus music is visibly highlighted immediately on every Settings entry;
it must not wait for an arrow or retain sound focus across reentry.

The p7 mode transition now resets logical audio focus to music and enables
its highlight whenever Settings is selected. Entering or reentering
does not change gains or attempt configuration persistence. Existing
arrow steps, supported-control gating, modal/pointer capture and
cancellation safeguards remain unchanged. This establishes activation;
the supported-thumb pointer follow-up is below. Held-key repeat remains open.

All six focused audio-menu tests pass. The new 1x/1.5x/2x regression
first failed on the missing initial highlight, then passed with immediate
music focus, sound selection, reentry through both Load and Save, first-key
music-channel routing, unchanged gains on activation and unchanged
canonical gameplay state. Artwork/track regressions now distinguish the
focused thumb from actual hover or captured-push feedback. Affected
all-target checks, binary build, formatting and whitespace checks pass.

Owned original-asset PID 1057 at 2560x1782 verified immediate music
highlight without an arrow, Down to sound, reentry from Load and Save,
and reopening the whole menu. Configuration hashes stayed unchanged for
focus-only entry/navigation; the first Left after every reentry changed
only music by 0.1. Both isolated gains were restored to 0.5. All ten
user saves, real user configuration and fixture 96 remained hash-identical;
party, inventory and money were unchanged. Screenshots were visually
reviewed. An earlier owned helper used an incomplete equipment fixture
and failed to load; its required `accessories` array was supplied before
the passing run. Both owned processes and all owned helper, fixture,
configuration and credential files were cleaned up; logs/screenshots remain.

Publication timing remains a separate follow-up. Original handlers
`0x00481720` and `0x00481780` inline-read the sliders' `+0x4b0`
current values, invert them and update live audio-owner fields; a missing
imported getter does not imply deferred gain publication. This does not
locate the original configuration writer or resolve the earlier
synthetic pre-release observation. No rollback or persistence policy
was changed in this activation slice.

#### Audio thumb hover is separate from logical focus

The owned CEGUIBase `ButtonBase::onMouseMove` at RVA `0x000448e0`
calls `updateInternalState` (`0x000445e0`), which recomputes the
thumb's `+0x4b1` hover flag from the pointer target and capture/push
state. `Thumb::onMouseMove` delegates to this base handler at
`0x000a8d51`. `ButtonBase::onMouseLeaves` explicitly clears that flag
at `0x000449d0`; it does not change System's logical slider selection.
System Up/Down transitions directly clear/set the old/new thumb flags
(`0x00481949..0x00481979`, `0x00481a06..0x00481a38`), whereas Up
on music jumps directly to the return at `0x00481ba4`. Left/Right
call the value setter without an unconditional focus-highlight write.
Thus keyboard selection is not a permanent OR condition for highlighting.

The p7 screen now keeps per-thumb highlight flags separately from its
logical audio focus. Enter/move/leave pointer transitions update those
flags, while unchanged pointer positions do not overwrite newly selected
keyboard feedback on every painted frame. Moving within a thumb can
restore its hover after keyboard navigation cleared it; both thumbs can
then highlight until that pointer leaves. Leaving the keyboard-selected
thumb clears its highlight without retargeting the next volume key.
Clamped navigation and Left/Right do not synthesize a fresh highlight.
Immediate music highlight on Settings entry, pushed artwork outside a
captured thumb, modal suppression, rollback and persistence policy remain.

All seven focused audio tests pass, with affected all-target checks,
binary build, formatting and whitespace checks. The new three-scale
regression first failed on the sticky keyboard highlight, then passed
pointer leave/reentry, logical-channel retention, first-Up/endpoint no-ops,
stationary-pointer keyboard transitions, renewed movement, simultaneous
highlights and outside-capture cancellation. The existing capture test
now expects leaving the cancelled thumb to clear its hover rather than
reasserting keyboard highlight. Canonical gameplay state stays unchanged.

Owned original-asset PID 2211 at 2560x1782 verified these pointer/key
sequences through screenshots with automated highlight-color checks and
visual review. First Left after leaving music still persisted only music;
after visiting music with sound selected, Left still changed only sound.
Focus/pointer-only sequences and cancelled dragging kept the observed
isolated configuration bytes stable. These historical hash-only checks
did not detect identical rewrites, as diagnosed below. Both gains were
restored to 0.5. All ten user
saves, the real configuration and fixture 96 remained hash-identical;
party, inventory and money were unchanged. The engine log was clean,
and the owned process, helper, fixture, configuration and credentials
were removed. Logs/screenshots remain in session artifacts.

This closes the supported-thumb mixed-pointer hover slice, not all native
settings-controller behavior. Held-key repeat, unsupported focus nodes,
the original configuration/cancel lifecycle and the earlier synthetic
pre-release publication observation remain open.

#### Authored Settings labels without fabricated text overlays

The owned `SystemSetting.xml` uses the image-only `cucunyouxi` widget
for its vertical page title (local rectangle 0,0 to 51,236); Settings
selects the `zi0:xitongsheding` image. Within `SettingWindow0`, `zi`
uses the `maimai0:yinyue` image for both music/sound labels at local
69,36 to 130,111. The sliders have transparent container/thumb images
and no text children or endpoint-caption properties. The panel's
`Savewindowblanknew` header is also image-based, not a second title widget.

Idle Settings now retains those authored images without the additional
horizontal text title, minimum/maximum captions or implementation-status
helper paragraph. This deliberately changes only Settings presentation:
unsupported controls remain hidden and their navigation stays gated.
Audio interactions, explicit persistence-error modals, ordinary Save/Load
presentation and portable-save composition are unchanged.

All seven focused audio tests pass, along with affected all-target checks,
binary build, formatting and whitespace checks. The existing three-scale
artwork regression now rejects idle text commands at minimum/midpoint/maximum;
it failed before the change. Thumb geometry, focused/hover/captured artwork,
canonical state and the separate persistence-error regression still pass.

Owned original-asset PID 3527 at 2560x1782 verified midpoint, opposite
minimum/maximum endpoints, restoration and Settings reentry. Visually
reviewed screenshots retain the vertical title and music/sound image labels,
without the duplicate title, endpoint captions or helper overlay. Both
isolated gains were restored to 0.5; the observed post-entry idle/reentry
hashes stayed stable. The writer-attempt audit below establishes why
those historical hash-only checks cannot certify absence of writes.
All ten user saves, real user configuration and fixture 96 remained
hash-identical; party, inventory and money were unchanged. The engine
log was clean. The owned process, helper, fixture, configuration and
credentials were removed; logs/screenshots remain in session artifacts.
Native persistence/cancel timing and held-key repeat remain unresolved;
this label slice makes no input or persistence-policy change.

#### Remaining System mode headings

The owned layout's `cucunyouxi` is an image-only 51x236 vertical
title, not a second horizontal text caption. Native Load
`0x004808c8..0x00480a14` selects `zi0:duquyouxi`; Save
`0x00480b9c..0x00480ce9` selects `zi0:chucunyouxi`. Both call the
same image object at window `+0xb4` through IAT `0x00842140`.
The dump's target `0x0129cff0` resolves to the owned CEGUIBase
export `StaticImage::setImage(String const&, String const&)`.
The base System activation at `0x0047f85b..0x0047f905` similarly
selects `zi0:xitong`.

The remaining fabricated horizontal Save/Load/Exit captions have
been removed. Their vertical title-image changes, page/slot labels,
existing Exit controls, confirmations and cancellation remain intact.
Settings already omitted that overlay; portable saving was already
excluded. This does not certify the existing Exit page's complete
composition, implement unsupported Settings controls or change any
audio/persistence policy.

All ten focused System tests pass. The existing three-scale page-label
regression now rejects text in the horizontal header band across all
four modes, preserves page labels and selection markers through
Save/Load navigation, verifies the existing Exit action labels and
returns from Exit to Load without changing canonical state. The new
assertion failed before the four-line overlay removal. Affected
all-target check, binary build, formatting and whitespace checks pass.

Owned original-asset PID 6851 at 2560x1782 verified Save, Load, Exit,
an explicitly cancelled return-to-title confirmation and mode reentry.
The three vertical title-image regions are distinct, and Save/Load
reentry regions are byte-identical to their initial images. Reviewed
screenshots retain those titles without the extra horizontal captions.
Party/resources, inventory, money, leader, quest progress, script
globals and the private configuration stayed unchanged. All ten user
saves, the real config and the exclusive fixture remained hash-identical.
The owned process, helper, fixture, config and discovery credentials
were removed; clean engine logs and screenshots remain.

Two earlier runs (PIDs 6588/6702) also visited Settings. Their heading
and reentry checks passed, but the whole-file private-config no-write
assertion failed: the diagnostic checkpoints place the rewrite at
Settings entry while reported master/music/sound values remain
0/0.5/0.5. These are not certified quiet-config acceptance runs.
All user data stayed unchanged and both runs were cleaned up with
no engine panic/error records. The following audit identifies the
rewrite source; the paint-only heading change itself did not alter it.

#### Native System Exit confirmation (`BtnExit`)

`SystemSetting.xml` has no two-choice Exit page. Disassembly of `pal4_dump.exe`
`BtnExit` callback (`0x00480f80..0x00481088`) shows that clicking `BtnExit`
hides the active Save/Load/Settings pages, sets mode `3`, and immediately opens
`CommonDialog` type `3` at relative `(0.3, 0.4)` (`240, 240` on 800x600) using
`Pal4db.db` `GameString` ID `217` (`0xd9`):
`确定要返回<colour red=255 green=187 blue=0 alpha=255>标题界面</colour><dc0>吗？</dc0>`.
The dialog callback (`0x00481090..0x0048110b`) sends `"close_system_ui"` and
returns to the title screen when `result == 1` (Confirm), and otherwise hides
the Exit panel and restores the controller.

`system_menu.p7` now removes the fabricated `"返回标题画面"` / `"退出游戏"`
page and opens `CommonDialog` directly on `BtnExit` at `(240, 240)` with the
white/gold `GameString[217]` color runs (`item_actions.confirmation_text`).
Confirm submits `SystemAction::Title`; Cancel (`BtNo`) and `Escape` dismiss
without mutating state, and Space does not accept the destructive default.

All 12 focused `system_*` tests in `pal4_game_menu_ui`, `cargo check`,
`cargo build`, `cargo fmt --all -- --check`, and `git diff --check` passed.
Isolated original-asset acceptance with owned PID 22374 at 2560x1782 visually
verified the rendered `确定要返回标题界面吗？` dialog, cross and Escape
cancellation, unchanged canonical state and script globals, clean engine log,
and identical SHA-256/mtime fingerprints for all user saves, user config, and
owned resources. Owned resources and helper were removed; logs and screenshots
remain.

#### Settings persistence guards and eager p7 boolean evaluation

The private-config rewrite is an implementation bug, not evidence of
native publication timing. Owned diagnostic PID 7797 observed unchanged
configuration bytes through Save, Load and Settings button-down, then a
formatting-only rewrite on Settings button-up with no semantic TOML
changes. Temporary writer backtraces identified
`Pal4MenuState::save_audio_settings`: 53 attempts over roughly four
seconds, continuing every Settings frame with gains still 0/0.5/0.5.
The temporary instrumentation has been removed.

p7 generates both operands before emitting its boolean `And`/`Or`
instruction (`p7/src/bytecode/codegen/expression/operations.rs`).
Consequently, `save_audio && !self.game.save_audio_settings()` invokes
the writer even when `save_audio` is false. This also explains the
earlier observed publication before an explicitly held gesture ended.
Byte hashes alone miss subsequent rewrites of already-normalized TOML.
Both System writer sites now use explicit nested conditionals: paint
requires the existing commit flag, and keyboard persistence requires
an accepted setter. No compiler/language change or new native timing
policy is introduced; existing accepted-gesture saving, drag rollback
and explicit persistence-error modals are preserved.

A test-only intrinsic counts attempted calls before delegating to the
real backend, whose persistence-disabled fixture previously concealed
this side effect. The new three-scale regression failed before the
guard fix (four attempts during entry/idle instead of zero). It now
verifies entry/idle, focus, clamped keys, cancelled capture, single
keyboard/pointer commits, no repeated attempts behind an error modal,
mode reentry and unchanged canonical state. All eleven focused System
tests, affected all-target check/build, formatting and whitespace
checks pass.

Owned original-asset PID 8906 at 2560x1782 verified both file hash and
modification time through entry, focus-only input, held/cancelled drags,
normalized-config idle, clamped keys and Settings reentry. A completed
drag persisted only music; the next sound key persisted only sound,
and wheel steps restored both gains to 0.5. No unrelated semantic
configuration fields changed. Screenshots retain native labels and
capture/focus feedback. The first post-fix run (PID 8784) passed quiet
entry/capture/cancel checks but rejected the drag target with an overly
strict floating-point tolerance; the accepted run permits the expected
physical-pixel rounding (0.002 gain tolerance, observed difference
about 0.001). File no-write assertions remain exact.

Canonical party/resources, inventory, money, leader and quest progress
were unchanged. All ten user saves, real user configuration and fixture
96 stayed hash-identical; the engine log is clean. Both owned processes,
their fixtures, private configs and credentials were removed; logs and
screenshots remain in session artifacts. This closes the unintended
entry/idle writer and resolves the synthetic pre-release discrepancy,
not the original game's still-unproven configuration/cancel lifecycle,
held-key repeat or unsupported Settings controls.

#### Host-driven repeat pulses for supported Settings arrows

The original Windows message dispatcher `0x00411450` maps
`WM_KEYDOWN` to `0x004114af` (jump table `0x004119b4` /
`0x004119a0`). The virtual-key translator `0x00411c80` is a
stateless map lookup. The arrow arms at
`0x004114d6..0x0041155f` forward key downs through IAT `0x00842268`
without testing the message's previous-state/repeat bit. That import
resolves to CEGUIBase `System::injectKeyDown`, RVA `0x000def00`.
It dispatches through the active window's key-down handler at
`0x000def57..0x000def97`, without suppressing a held arrow.
System's `0x004818f0` handler therefore navigates or steps the selected
slider on delivered host repeats, not a separately established
game-owned repeat timer. No native delay/rate constant is inferred.

The engine now retains a separate per-frame repeat pulse. Windows
records `WM_KEYDOWN` bit 30 without replacing the initial press edge;
winit preserves its existing pressed-event behavior while also
identifying repeated downs. Frame reset clears repeats while retaining
held state. Synthetic input OR-merges physical repeats and reports an
explicit second `down` as a repeat, without changing its legacy press
edge. `IInputService::key_pressed_or_repeated` exposes this through
regenerated bindings; only supported System Settings arrows opt in.
Escape, activation, ordinary Save/Load navigation and other existing
consumers keep their existing queries. No timer, repeat acceleration
or new gain-publication policy is introduced.

The three-scale p7 regression failed before opting the System arrows
in. It now covers repeat-only Up/Down channel selection and 10% gain
steps, error-modal suppression, no spontaneous idle repetition,
captured-thumb blocking/cancel, mode guards, reentry and canonical
state preservation. Seven focused engine input tests, one real COM
input-service test and all twelve System regressions pass, together
with affected all-target check/build, formatting and whitespace checks.
The low-level tests cover initial-plus-repeat accumulation, reset,
held-only frames, physical-repeat overlay merging and unchanged
legacy synthetic edges. The dependent PAL3 input mock implements the
new query too; all seven PAL3 menu tests and the combined PAL3/PAL4
all-target check pass (the existing performance profile stays ignored).

Owned original-asset PID 12481 at 2560x1782 verified explicit repeated
downs increase music 0.5 -> 0.6 -> 0.7 and decrease sound
0.5 -> 0.4 -> 0.3. Held-without-event, release, focus-only input,
captured repeats/cancellation, clamped repeats and reentry leave
configuration hash and modification time exactly unchanged.
An ordinary Load page's marker/label crop stays pixel-identical
after a repeated down, proving that consumer did not gain repeat
activation. Both private gains were restored to 0.5, with no unrelated
semantic configuration changes. Reviewed screenshots retain the
expected per-channel highlight. Party/resources, inventory, money,
leader/position, scene/block, quest progress and observed script globals
were unchanged. All ten user saves, real user config and exclusive
fixture 96 stayed hash-identical; the engine log is clean.
The owned process, fixture, helper, private config and credentials
were removed; logs/screenshots remain in session artifacts.

This is frame-sampled host-repeat support, not a claim that multiple
ordered key messages within one frame are preserved individually.
No Windows runtime acceptance was available on this macOS host;
the Windows adapter uses the tested shared pulse accumulator.
The original configuration/cancel lifecycle, unsupported Settings
focus continuation and burst-event ordering remain open.

### Verified adventure-item effects

The next native trace used only the owned original game's executable mapping,
with the same read-only inspection policy and image base described above.
Recovery callback `0x0057fbe0` routes proportional HP/MP through
`0x005806f0`. Its mode-4 paths at `0x00580798` and `0x005807c2` store the
maximum-times-rate result as a 32-bit float before resource application.
Recovery now follows that float arithmetic instead of truncating an extended
precision product too early: 45% of 200 HP restores 90, not 89. Food still
requires a living eligible party member, applies both resource groups, clamps
at effective maxima, and consumes once only when a resource changes.

Revival properties 3029–3031 and condition-removal properties 3032–3033,
3035–3040 and 3049–3055 have `CANUSE_IN_SYSUI=0` in this corpus. They are
not enabled as adventure cures; adding combat conditions or revival semantics
to make them usable here would invent behavior. Their attached chains remain
unsupported by the adventure recovery decoder.

Portable-save property 3182 (元祖星空) is the remaining menu-enabled support
item: category 2, target 0, skill 7294, function 9120. The function registration
at `0x005893a5` points to the no-op `0x004ee840`: this is **not** an ordinary
stat skill. Inventory use at `0x004728a3` explicitly recognizes item 3182 and
calls `0x00473740`. That handler removes one copy through `0x004c6a30` before
dispatching `show_save_ui` (descriptor `0x008a66a4`). Cancellation does not
refund it. The bridge opens a save-only browser with transient property-menu
source context and spends one copy, with live availability, story locks and
menu grants checked before either change. Actual browser dismissal returns
to the same property category with a non-restoring rebuild; cancelling a
save confirmation or completing a save does not dismiss the browser.
No file is written merely by opening the page. See the portable-save
return trace below for the callback and validation evidence.
Unknown or modified attached effects are not silently ignored.

Earth-pearl property 3067 (`0xbfb`, 土灵珠) is a separate native special case
despite its zero `can_use_in_menu` database flag:
- Eligibility (`0x004e4e5c..0x004e4e78`, `0x004722dc..0x004724b2`): requires
  free exploration (`0x423190->0x426260`, not menu-forced / system-busy /
  player-locked) and queries `Pal4db.db` `Scene` by exact `(SCENE, SECTION)`
  match (`0x472710`), enabling Use iff `Scene.EARTHBALL > 0`. Discard stays
  disabled (`0x00472521..0x00472529`).
- Activation (`0x0047287e..0x004728a1`, `0x004735c0..0x004736f3`): bypasses
  the character target selector (`0x4b61a0`), records `3067` in the active
  category's `property_use_cache` (`0x4c6c60`) without consuming the item,
  plays `WA43.wav` (`0x8aeed4`), launches `"EarthBall"` on the active scene's
  `.csb` module (`[scene_mgr + 0xd4]`, `PFNSkipScript[EarthBall]`), and fires
  menu-close (`0x8a6ec4`). All 19 dungeon scripts (`M01..M20` except `M04`)
  implement `EarthBall()` with standard syscalls (`giPlayerLock`, `giFadeOut`,
  `giArenaIsBlock`/`giArenaLoad`, `giPlayerCurrentSetPos`/`Ang`,
  `giCameraSet`, `giFadeIn`, `giWaitFade`, `giPlayerUnLock`, and plot-gated
  refusal dialogs such as `M17.csb`).
- Normal property-use sound (`0x00472930..0x00472a35`): target-use callback
  plays `WD001.WAV` (`0x8a7334`) before applying the item skill and consuming
  one copy (no floating numbers or particle effects are triggered by `0x472930`).
- Implementation & validation: `GameplayCatalog::scene_earthball` /
  `scene_allows_earth_ball`, `Pal4Session::request_earth_ball_in_category` /
  `queue_ui_sound`, `Pal4MenuState::can_use` / `use_item_in_category` /
  `item_target`, and `OpenPAL4Director` UI sound draining + `EarthBall`
  dispatch. Verified with `earth_ball_gating_activation_and_property_use_sounds`
  plus isolated live acceptance: in `Q01/Q01` (`EARTHBALL=0`) `使用`/`丢弃`
  stay disabled; in `M01/1` (`EARTHBALL=1`) activating `土灵珠` closes the
  menu immediately, runs `M01.csb::EarthBall()` teleporting from `(100,0,100)`
  to the entrance `(-638.57, 40.06, 2595.76)`, preserves `inventory[3067]=1`,
  and caches `3067` in `property_use_cache[2]`.

Validation includes recorded-host item use, save-page entry/cancellation,
one-copy consumption and rejected duplicate use, story/menu gating, food
rounding, and original-database recovery/adventure integration tests.
Live Q01 checks with isolated slots verified portable-save entry and
cancellation, 45%-HP/15%-MP food restoring 90 HP/4 MP from the controlled
200-HP fixture, refusal to consume a battle-only revival item, and persistence
of recovered resources and spent quantities through save/reload. Existing user
saves were untouched; owned test slots/configuration and the executable
inspection copy were removed.

### Native-menu typography and inventory list presentation

Menu text now uses the original `system.font` (`simsun.ttc`, 13-pixel em)
alongside the existing `SystemBold` reward face. Both faces register between
frames without replacing one another. SimSun's 256-unit em has
ascender/descender 220/-36 and line gap 36: CJK advances are 13 pixels and
native line spacing is 14.828125 pixels. CEGUIBase `0x100b6acd..0x100b6b23`
derives baseline/line spacing from the face and pixel em; getters at
`0x10018130`/`0x10018150` return those metrics. Text measurement and drawing
share the selected native face and canvas scale. Description wrapping now
measures glyph widths instead of inserting a break every 24 characters, and
preserves authored line breaks. Property/equipment descriptions retain their
10/9-pixel extra line spacing.

OIRAMLOOK `OLDefaultItem::getPixelSize` (`0x10090580`) rounds the font line
spacing with `PixelAlignOffset=0.5`, adds the 4-pixel row separator and the
layout's `ItemHeightExtent=8`, giving a 27-pixel row pitch. The current native
rectangles show seven property rows and five equipment rows. Row separators,
selection/hover imagery, scrollbar track, arrows and segmented thumb now use
the shipped `gy0`, `OiramLook` and `MultiList0` cells. The layout loader uploads
imagesets referenced by raw scrollbar properties, not just ordinary button
states. `OLDefaultItem::draw` (`0x10090640`) selects the list's gray selected
text or black ordinary text; defaults are initialized at `0x10091aa8..0x10091b07`.
Wheel/arrows, track paging and thumb dragging change the first visible row
without selecting or using an item; idle updates preserve that position.
Keyboard navigation reveals its selection.

Window metadata supplies native label colors and horizontal alignment,
including dark-blue elapsed time and right-aligned yellow money. Equipment
labels now follow the original widget order: weapon/head/body/feet/accessories
map to `ImageRoleEquip1/4/2/3/5/6`, not numeric widget order. All ten native
stat widgets display physical and elemental values; their `systemBold` font
metadata is honored. Custom page/empty footers and action instructions no
longer overwrite the original effect-description area. Keyboard use/equip
remains available as a quick shortcut; the interaction pass below replaces
pointer double-click activation with a single-click action menu.

Focused tests cover both fonts in one atlas, original bold reward metrics,
mixed-width wrapping/measurement, raw original image references and colors,
equipment slot order/elements, scrolling, idle preservation and input capture
at 800x600, 1600x900, 2x HiDPI and horizontal/vertical letterboxing. Live
2560x1782 Q01 checks with an owned fixture verify hover, wheel/drag scrolling,
keyboard reveal, one-copy recovery use, head-equipment changes, movement
blocking, System entry and resource/equipment/quantity persistence through
save/reload. Existing user saves are not modified.

This is a bounded presentation pass, not complete native UI parity. The original
Windows executable could not run on this macOS host, so no new original-runtime
screenshot or physical OS-input comparison is claimed. Native list
header/padding, cross-run rich-text punctuation rules
and explicit accessory-slot selection still require
follow-up. Magic, Forging,
Quest and the on-screen world-map picker remain unimplemented.

#### Description-only FormatForSC wrapping

The owned PropertyWindow explicitly sets `FormatForSC=True` on
PropertyDescription and PropertyProp; EquipmentWindow does the same for
StaticDescription and StaticProperty. Those four plain-description/effect
widgets now opt into `IUiHost::text_at_native_sc`. Other native text and
confirmation/color-run rendering retain their existing paths.

Oiram's RichTextFrame constructor at RVA `0x5700` enables AutoBreak but
initializes FormatForSC false through `0x5850`. The split helper at `0x63f0`
checks that flag at `0x6441`. Its initial boundary check and inline second
check each move one character back from the fitted prefix when that prefix
ends in a forbidden opening mark or the remainder begins with a forbidden
closing mark. The replacement StableWidthText retains the old prefix width
(`0x65a1..0x65c2`, `0x6766..0x678c`), so the shortened prefix is not greedily
filled again. The native font splitter at CEGUIBase RVA `0xb3b70` allows
advances exactly equal to the available width.

The exact punctuation sets are initialized at Oiram RVAs `0x5560`/`0x5600`
from GBK strings at `0x1c0c68`/`0x1c0c90`, converted by TextUtils::AnsiToUtf8.
Their String globals are `0x1cac30` (leading-forbidden) and `0x1ca9d8`
(trailing-forbidden). These are not general Unicode line-break classes:
for example, ASCII double quote is in both sets, while ASCII comma is not
the full-width Chinese comma. The formatter uses the measured native face,
repairs at most twice, preserves explicit newlines and existing ASCII
character splitting, and guarantees progress in pathologically narrow
areas instead of repeatedly producing an empty prefix. That narrow-area
guard is not a claim about the original widget's degenerate retry behavior.

This is not full rich-text parity. Cross-color/multi-glyph lines, general
non-opt-in rich-text frames, and optional `XmlAutoBreakProcessor` activation
remain separate work. The latter's `WrapDelimiters` global at `0x1cace0`
initializes from the full-width colon at `0x1c0d20`; its existence does not
justify inventing English word grouping. The owned game's Oiram loaded base is
`0x00fe0000`. Its direct `RichTextFrame::setFormatForSC` import is IAT
`0x008426a8`, called at `0x004b174f`; that owner's use still needs tracing
before applying this rule to unrelated screens.

#### Plain-description post-wrap settlement and StableWidthText spacing

Tracing Oiram's `RichTextFrame::formatText` (`0x58e0`) showed that after
`autoBreak` (`0x5bb0`) it unconditionally runs `reformatLines` (`0x5fb0` at
`0x591f`) before `collectLineGlyphs` (`0x5db0`). `reformatLines` inspects each
adjacent `DocLine` boundary once: when the current line's first text glyph
starts with a leading-forbidden mark (`0x6065..0x60ab`, global `0x101cac30`),
the previous line does not end in a hard line-break (`0x60ad..0x60c0`), and
the previous line's cached width plus the moved character's width is `<=` the
available width (`0x61b1..0x61d4`), it appends that single character to the
previous `DocLine` (`addGlyph` `0x5280` at `0x61dd`) and replaces the current
first glyph with a `StableWidthText` remainder that retains the original first
glyph's width (`0x616b..0x618e`). No repeated greedy refill occurs at the same
boundary.

Crucially, `StableWidthText` (`0x4e20`) does not render as a tightly packed
string: `cacheGlyph` (`0x4e50..0x4f81`) and `getTextWidth` (`0x4f90..0x5068`)
use CEGUI `TextFormatting = 8` (`getFormattedTextExtent` RVA `0xb75a0` ->
`0xb76bb` returning `max(natural, rect_width)`, and `drawTextLineAverageWidth`
RVA `0xb5e30` dispatched from `0xb3fbb`), dividing surplus width evenly across
all `N` characters (`surplus / N`) rather than `N - 1`. `DocLine::cacheLines`
(`0x5480`) advances each glyph by its reserved width (`0x54cf..0x54fb`), so a
moved punctuation suffix starts at the previous run's reserved width rather
than its natural shortened string width.

`ui_host::native_sc_text_runs` and both production (`text_at_native_sc`) and
recording hosts now emit positioned runs matching this bounded plain-text
model for the four opt-in description/effect widgets, preserving original
`NativeTextStyle` metadata, native line height, finite-coordinate checks, and
unchanged opt-out `text_at_native` behavior.

All 16 `ui_host_smoke` tests (including `native_sc_post_wrap_uses_reserved_widths_and_does_not_cross_hard_breaks`
and production ImGui `SourceHanSerif-Regular.ttf` vertex-equality checks at
1x/1.5x/2x and 1x/2x DPI) and all 67 `pal4_game_menu_ui` tests passed, along
with `cargo check`, `cargo build`, `cargo fmt --all -- --check`, and
`git diff --check`.

Authenticated original-asset acceptance with owned PID 17248 at 2560x1782
verified item 3000's distributed shortened first line (ink right edge 667.135,
`效。` on line 2), exact pixel identity on Property -> Equipment -> popup ->
cancel -> Property reentry, unchanged canonical state and script globals,
clean engine log, and identical SHA-256/mtime fingerprints for all user saves,
user config, and owned resources. The owned process, fixture, private config,
discovery credentials, and helper were removed; logs and screenshots remain.
(Note: the narrow leading-quote post-wrap move does not naturally trigger on
authored 292px item 3000 text, so that edge behavior is verified by the
recorder and production ImGui unit regressions rather than claimed from live
item 3000 text.)

The bridge regression covers closing/opening marks, two repairs, native-set
versus ASCII punctuation, exact-width fits, explicit breaks, narrow/no-wrap
areas and unchanged opt-out rendering at 1x/1.5x/2x. The menu regression
checks both Property and Equipment descriptions, native line spacing and
unchanged canonical state at those scales. All 54 menu tests and 15 UI-host
smoke tests passed, with the affected all-target check, binary build,
formatting and whitespace checks.

Authenticated original-asset acceptance with owned PID91518 at 2560x1782
verified actual item3000's description: the first line ends with 疗 and the
second reads 效。, keeping the full stop with its preceding character.
The initial load reply timed out but was observed without replay. Browsing
and closing changed no party resources, inventory or money; no use/save
command or confirmation was issued. All ten original saves and the
exclusive fixture remained hash-identical, and no panic/runtime errors
were logged. The owned process, fixture, configuration, discovery
credentials and helper were removed; the screenshot and acceptance log remain.

### Native inventory action prompts and unequipping

Original `Tutorial` entries 2/3 describe single-click use/equip/discard
actions, portrait selection for property use, and clicking equipped names to
unequip. Weapons cannot be unequipped. `menuWindow.xml` supplies the
76-pixel-wide panel and 63x28 button template; its native builder is
`0x004b39a0`. `RoleSelectorWindow.xml` supplies party panels, portraits,
resource labels/gauges and close artwork. `CommonDialog.xml` supplies the
checkmark/cancel controls and dialog frames. GameString 104 asks to discard
**all** of a property; 106 asks to discard one equipment item. Both highlight
the item name with RGB 255/187/0; the authored message widget uses SystemBold
with white default text on the dark dialog panel. The property menu callback at
`0x0047250c..0x0047252d` disables discard for story-category properties and
Earth pearl 3067.

The p7 item-action presenter now uses those original layouts/atlases. A
completed list-row click captures the item ID and role without immediately
consuming or equipping it. Single- and whole-party recovery open the original
portrait selector; selecting a present, eligible living member performs the
authoritative transaction. Whole-party recovery affects all eligible members
but spends only one copy. Portable save retains its targetless path.
Unsupported adventure effects remain disabled.
Full resources do not hide a valid target, but a no-effect use still fails
without spending stock. Successful targeted use keeps the selector open
while copies remain, allowing the next click to choose the same or another
eligible party member. Using the last copy closes the selector.

Popup/target/confirmation input cannot reach the toolbar, close control,
category list, scrolling or preview drag underneath. Escape cancels the
active prompt before closing the main menu; target-selector dismissal
returns directly to the list without reopening item actions. Outside
selector clicks are captured without dismissing it. Target selection accepts
completed pointer clicks or explicit Enter on the focused member.
Destructive confirmation requires completed pointer clicks, with no
Enter/Space default for discard. Discard removes the
whole current property stack through the property-history helper, or one
backpack equipment copy through the equipment-instance helper. Conditions,
stock, active tab and menu permissions are rechecked when submitting, so a
stale prompt cannot bypass a revoked permission or discard an equipped copy.

Equipped-name clicks now return slots 1–5 to the backpack. Weapon slot 0,
empty/invalid slots, absent members, unknown equipment and overflowing stock
are rejected. The transaction validates on a state copy, preserves grant
recency and instance identity for remaining equipment, recalculates effective
stats and clamps resources before publishing. Accessory equipping still uses
the verified first-free-then-first-slot rule; no unverified explicit slot
chooser has been added.

Validation covers 21 menu/UI tests, 19 persistent-state tests and two layout/
original-image-reference tests, affected all-target checks, binary build and
formatting. Live authenticated 2560x1782 Q01 acceptance with an exclusively
reserved temporary save verifies target cancellation, one-copy recovery of
the clicked party member, explicit discard/cancel and input capture,
head equip/unequip, weapon protection, and persistence of discarded quantities
and the unequipped snapshot after deliberately changing live equipment.
Existing user saves are untouched. Original Windows-runtime comparison is
still unavailable on this host. Exact dynamic dialog/selector placement,
native punctuation-aware rich-text wrapping and the
remaining list/typography details are not certified as pixel/input parity.

The repeat-use follow-up is grounded in the owned original executable:
the `use_property` binding at `0x004702e7` selects handler `0x00472850`,
which opens the role selector with callback `0x00472930`. After applying
the effect and removing one copy (`0x004729d1..0x004729e3`), the callback
looks up the remaining inventory record. Only the absent-record branch
at `0x004729e8..0x00472a09` invokes the selector helper with three zero
arguments to close it. When stock remains, it refreshes the item's quantity
instead. Selector click dispatch `0x004b6300..0x004b6342` invokes the callback
and refreshes the role panels without automatically closing the selector.
Unsupported/no-effect transactions still cannot spend stock, and portable-save
handling is unchanged.

The ordinary-use dispatcher at `0x0047287a..0x004728f0` opens the selector
without bypassing it for whole-party items; its exceptions are Earth pearl
3067 and portable-save item 3182. Callback `0x0047297a..0x004729bb` checks
target 3 and applies the effect across party slots before the shared
one-copy consumption at `0x004729d1`. The pointer Use action now routes
target 3 through the same selection/repeat/exhaustion flow as target 1,
instead of immediately healing the party when the popup button is clicked.
Existing keyboard quick-use remains unchanged. This introduces no new
effect implementation or revival support; living/present/usable-by checks
and atomic party recovery still come from the authoritative state layer.

All 23 menu/UI tests pass with expanded 1x/1.5x/2x cases for retained
selection, resource refresh, a different second target, exhaustion closure,
continued modal input capture, permission revocation between uses and
held-input protection. A full-resource second click verifies no-effect
stock preservation. Affected all-target checks, binary build, formatting and
whitespace checks pass. Live authenticated 2560x1782 Q01/Q01 acceptance with
two copies of property 3000 heals Yun Tianhe from 10 to 310, retains the
selector with one copy, then heals Han Lingsha from 20 to 320 without reopening
the popup and closes the selector at zero copies. Money remains 6754.
Screenshots confirm refreshed gauges and selector retention/closure; the
owned log has no runtime errors. The owned process, discovery credentials,
temporary configuration and unchanged exclusively reserved save fixture
were removed.

The whole-party follow-up passes all 24 menu/UI tests, affected all-target
checks, binary build, formatting and whitespace checks. Its focused
1x/1.5x/2x cases cover opening/cancelling without mutation, dead-portrait
rejection, one-copy recovery across multiple party members, retained
selection, a full-party no-effect attempt, confirming from a full-resource
member when another member needs recovery, and last-copy closure.
Live authenticated 2560x1782 Q01/Q01 acceptance uses the owned database's
target-3 property 3004 (`龙胆草`, skill 7204: 500 HP).
Opening, cancelling and clicking the dead third member preserve two copies
and all resources. The first valid confirmation changes HP 10/20 to 510/520
and leaves one copy with the selector open; the second changes both to 1000
and closes it at zero stock. The dead member remains at zero, the absent
member at 40, and money at 6754. Screenshots confirm the selector and gauge
updates; the owned log has no runtime errors. The owned process,
configuration/discovery credentials and unchanged exclusively reserved save
fixture were removed.

Target-selector layout follows the original refresh at
`0x004b6531..0x004b6873`: one member occupies authored slot 1, two occupy
slots 1 and 2, and three/four occupy consecutive slots starting at 0.
Present members are packed without reserving holes for absent role IDs.
The constructor at `0x004b5fb3..0x004b5fe2` captures each panel's and
`BtnRole` overlay's original position separately. Both now move to their
destination slots, with all panel descendants (portrait, resource labels
and gauges) retaining their own relative geometry. Absent members' sibling
`BtnRole` overlays are hidden too. Target clicks use the authored 129x257
overlay, not the surrounding 166x336 decorative panel.

The original refresh also sets `PanelClose`'s X coordinate to the midpoint
between the first panel's left edge and the last panel's right edge, minus
half the close panel's width (`0x004b6836..0x004b686d`; multiplier at
`0x00842d90` is 0.5). Its button moves with it. A completed close-button
click dismisses the selector without spending an item or reopening the
action popup; pressing alone does not dismiss it. Escape also dismisses
directly, while outside clicks remain captured. These dismissal semantics
are verified in the later selector follow-up below. The action popup's own
placement is unchanged.

All 25 menu/UI tests pass. Focused 1x/1.5x/2x cases cover one to four present
members, sparse role IDs, moved resource labels, decorative-margin
rejection, stable target identity after packing and completed close clicks.
Affected all-target checks, binary build, formatting and whitespace checks
pass. Live authenticated 2560x1782 Q01/Q01 acceptance with only Han Lingsha
and Murong Ziying present confirms that portraits, hover overlays, resource
labels/gauges and close artwork move together into slots 1/2. Clicking the
left panel's margin leaves two copies untouched; clicking Han Lingsha's
shifted portrait heals only her from 20 to 320 and leaves one copy.
The selector stays visible during the shifted close button's press and
returns to the popup on release, without additional spending. Absent
members' HP remains 10/30, Murong Ziying remains at 40 and money at 6754.
Retained screenshots cover selection, recovery, close press and closure;
the owned log has no runtime errors. The owned process, temporary
configuration/discovery credentials and unchanged exclusively reserved save
fixture were removed.

Discard confirmations now preserve the RGB 255/187/0 item-name span when it
crosses a line boundary instead of falling back to plain white text.
The prefix and suffix remain white. Wrapping uses measured SystemBold glyph
advances across all three spans; color boundaries neither force line breaks
nor reset the current line width. Explicit newlines are honored, glyph runs
are clipped to the original message rectangle, and rows starting below it
are not submitted. `IUiHost::text_line_height_native` exposes the same
font-derived line advance used by `text_at_native`, so multiline spans do
not approximate SystemBold's line spacing with its 13-pixel em size.
This fixes highlight retention; it does not claim the original runtime's
Chinese punctuation/word-breaking rules.

The follow-up passes 23 menu/UI tests and all 13 UI-host smoke tests, affected
all-target checks, binary build and formatting. Focused recording cases
cover short/long Chinese names, ASCII names, explicit newlines, constrained
height and 1x/1.5x/2x scaling. Real ImGui smoke checks exercise line-height
queries inside/outside a frame, DPI independence and invalid sizes.
Live authenticated 2560x1782 Q01/Q01 acceptance verifies the production
short-name confirmation's white/gold colors and cancellation without
changing stock or money. The long-name cases are synthetic recording tests,
not an original Windows-runtime visual comparison. The owned process,
temporary configuration/discovery credentials and exclusively reserved
save fixture were removed; the final log contains no runtime errors.

### Native bitmap level labels

`level_font.font` declares `Level_font`, references
`gamedata\ui\fonts\level_font_0.imageset`, and maps ASCII 48 to image `10`,
49–57 to images `1`–`9`. The imageset's actual name is `zi20`, not the font
name or filename stem. Its 256x16 atlas contains 15x12 **Chinese numeral**
glyphs: image `10` is **ten**, not zero. Treating these mappings as ordinary
horizontal decimal digits gives incorrect labels.

The original status builder at `0x004740cc..0x00474116` assigns `Level_font`
even though `RoleLevel1`–`RoleLevel4` have no authored `Font` property.
Equipment assigns the same font at `0x0044e803..0x0044e857`. Both call
`StaticText::setFormatting(2,2)` for horizontal/vertical centering.
Status formatter `0x004762d0` and equipment formatter `0x00453490` produce
the same explicit multiline strings. For levels 1–9 the format is
`%d\n \n`; exact tens use `%d\n\n%d\n \n ` with tens and zero; other
two-digit levels use `%d\n0\n%d\n \n ` with tens and units.
The native out-of-range result is `"0"`. These are intentional blank rows,
not word wrapping. `CEGUIBase.dll`'s centered-text line count at RVA
`0x000b74a8` counts every newline plus one, including a terminal newline.
Its static-font metrics at RVA `0x000b6bf5..0x000b6ca3` use the maximum
glyph height for both font height and line spacing: 12 pixels here.

The shared layout loader now resolves referenced static font definitions
and their declared atlases separately from ordinary UI imagesets. Glyph
metrics/UVs refer to the layout-owned upload; the cached p7 font retains
its owning layout, avoiding duplicate texture ownership or per-frame
uploads. The gameplay menu shares the equipment font across status and
equipment labels and preserves the original multiline formatting, centering
and scaling. Missing/incomplete bitmap fonts fall back to readable text.

Validation passes 22 menu/UI tests and 15 CEGUI parser/layout tests,
including owned-original-asset tests, affected all-target checks, binary
build and formatting. Recording tests cover levels 0, 1, 9, 10, 11, 20, 99
and 100 at three scales, exact blank-row placement and missing-font fallback.
Live authenticated 2560x1782 Q01/Q01 acceptance verifies the actual `zi20`
upload, status levels 10/1/99/20 and equipment role switching from 10 to 99.
The final live log has no runtime errors. Both owned helpers, discovery
credentials, temporary configuration and exclusively reserved slot 96 were
removed; existing saves were untouched. Original Windows-runtime screenshot
and physical OS-input comparison remain unavailable on this host.

### Continuous inventory-list scrolling

The owned `CEGUIBase.dll` routine `MultiColumnList::configureScrollbars`
at RVA `0x00076e10` sets the document size to the summed row heights,
page size to the list render-area height, and step size to
`max(1, page_height * 0.1)`. `MultiColumnList::onMouseWheel` at RVA
`0x00078700` subtracts `step_size * wheel_delta` from the floating-point
scroll position; it does not round to row indices. The Oiram list renderer
at RVA `0x00091d8b..0x00091da9` reads that floating-point position when
placing row separators, consistent with partially visible rows.

Property and equipment lists now retain a continuous native-canvas pixel
offset. Wheel deltas retain their magnitude (including fractional detents),
arrows use the native 10%-of-page step, track clicks page by the viewport
height, and thumb dragging maps continuously over the document range.
The first visible row is derived from the offset, not used as the scroll
unit. Row artwork, text and hit rectangles use the same shifted coordinates;
the extra partially visible row is painted inside the viewport clip.
Clipped portions cannot open an item action outside the viewport.
Keyboard navigation reveals a fully visible selected row, category changes
reset the offset, and inventory shrink clamps it to the new document end.

The 23 menu/UI tests pass with expanded 1x/1.5x/2x scroll coverage:
half-detents, nonintegral offsets, idle preservation, clipped and shifted
row clicks, arrow/page/thumb behavior, keyboard reveal and stock shrink.
Affected all-target checks, binary build, formatting and whitespace checks
pass. Live authenticated 2560x1782 Q01/Q01 acceptance shows partial rows
after a half-detent, drag-to-end clamping, and keyboard return to the
selected first item without changing stock or money. The final live log
has no runtime errors; the owned process, credentials/configuration and
exclusively reserved save fixture were removed.

The current scroll page size still uses the authored list rectangle;
this is not a claim of complete viewport pixel parity. Subsequent tracing
establishes header visibility/font provenance and the horizontal cell
geometry below. Header/vertical paint, hit and page metrics still need
to change together.

Further owned-binary tracing establishes that CEGUI's list constructor
at RVA `0x0007443d` defaults `ShowHeader` to true. The property-menu builder
adds empty-label columns with widths 0.5 and 0.4 at
`0x0047091c..0x004709bc`, then assigns `zi0:mingcheng` and `zi0:shuliang`
header artwork at `0x00470a66..0x00470b51`. Oiram's child layout multiplies
the font line spacing by 1.5 for header height (`0x00093c0c`); its frame-size
routine stores four 2-pixel extents (`0x00093da0`).
The property builder's subsequent calls at `0x00470b7a..0x00470b98`
disable sorting, user column sizing/dragging and user sort control;
they do not hide the header. Oiram's render-area routine `0x00093450`
accounts for header/separator height and frame extents before row drawing.
CEGUIBase `insertColumn` at RVA `0x00075cc0` converts owner-relative
widths through `relativeToAbsoluteX` and then header `absoluteToRelativeX`.
Those conversions use each passed window's own pixel size
(`0x000f3ac0` / `0x000f3b40`), with PixelAlignOffset rounding before
the header-relative division (`0x000f3910`); the 0.5/0.4 values must
not simply be multiplied by the row viewport's content width.
The horizontal column widths/insets/clipping are now implemented below.
The header and vertical render-area/row-origin formulas must still be
reconciled before changing row Y positions and scroll limits together.
Both shipped list widgets also set `ItemHeightExtent` to 8. The Oiram
`OLDefaultItem::getPixelSize` routine at RVA `0x00090580` includes the
owner's extra-height field (`+0x7c4`) in addition to font and row-separator
metrics; the whole row height must not be used as font line spacing.

#### Native list horizontal cells

The equipment builder replaces its XML columns too. It adds column 0
with width 0.6 at `0x0044ed9b..0x0044edb4`, then column 1 with width
0.35 at `0x0044efbc..0x0044efd3`. Its label images are
`zi0:mingcheng` and `zi0:dengji` (the property labels are
`zi0:mingcheng` / `zi0:shuliang`). All three original label images
are 37x17. The factors multiply the list owner's pixel width, not
the reduced row viewport width. Native insertion at CEGUIBase
`0x00075d39..0x00075d57` initializes each column's text formatting
to zero, left-aligned; neither menu imports/overrides
`setItemTextFormatting`.

The native rectangle layout is important when reading these routines:
CEGUIBase `Rect::getHeight` at RVA `0x00014670` subtracts member 0
from member 4, whereas `getWidth` at `0x00014660` subtracts member 8
from member 12. The members are **top, bottom, left, right**, not
left/top/right/bottom. Oiram `OLDefaultItem::draw` at
`0x000906f9..0x00090729` adds 7 to the text area's left edge and
subtracts 7 from its right edge. The cell's intersected clip is passed
separately to `cacheText`; left-aligned unwrapped names must not draw
through the neighboring quantity/level cell.

With the authored visible vertical scrollbar, Oiram's
`getListRenderArea` gives left inset 2 and right edge
`owner_width-scrollbar_width` (32-pixel scrollbar). Thus Property's
horizontal row area is X 379..651, width 272; Equipment's is
381..651, width 270. At native 1x, Property column widths round to
153/122 and Equipment to 182/106. The text starts at X 386/539 and
388/570 respectively. The last column can extend beyond the viewport:
it is clipped, not fitted back into the available row width.
CEGUIBase `configureScrollbars` at `0x00076e10..0x00076e64` sets
visibility from the stored flags; it does not automatically expose a
horizontal scrollbar for this overflow.

The p7 renderer now uses these owner-relative widths, rounded through
`IUiHost::pixel_aligned_native` in host/display coordinates before
converting back to canvas units. This matters at fractional scales:
Property's 153-pixel first column becomes 230 pixels at 1.5x, not
229.5. Each name/value has its own cell clip and seven-pixel text inset,
inside the shared row-viewport clip. Row artwork also excludes the
two-pixel left frame. Popup click routing excludes that frame, matching
the native `onMouseClicked` render-area containment test at CEGUIBase
`0x00078666..0x000786b3`; retained pointer hover is deliberately not
narrowed with it, since `onMouseMove` uses `getItemAtPoint` without
that containment test.

All 55 menu tests pass, including the new three-scale long-name,
per-cell clipping, rounded-width, frame/body/value-column click and full
canonical no-op regression. Existing equipment eligibility colors,
hover/selection artwork and portable-save underlay tests use the corrected
coordinates, including its fractional-scale quantity position. Affected
all-target checks, binary build, formatting and whitespace checks pass.
Owned original-asset PID 94353 at 2560x1782 verified original Property
names/quantities and Equipment names/level limits, inert frame clicks,
real popups from both columns, cancellation and unchanged party,
inventory and money. No use/equip/discard/save command was sent.
All ten user saves and the exclusive fixture remained hash-identical;
the process, fixture 96, helper, configuration, credentials and database
dump were removed. Screenshots, a readable comparison crop and logs remain
in session artifacts.

This is the horizontal cell slice, not completed header/vertical geometry
or header artwork. Column-separator artwork is implemented separately below.
Further tracing proves the default font is `system`
(`0x004bc222..0x004bc25f`), with fallback through
`Window::getFont` at CEGUIBase `0x000f0b40`; it does not inherit a
parent's font. The renderer adds a two-pixel row paint offset at Oiram
`0x00091e99` and reduces the render-area bottom by four at
`0x00091c34`, whereas row hit lookup at CEGUIBase `0x00077360`
uses the original area. Header height, these different vertical origins,
row text baseline, clipping and page/scroll limits must be implemented
as a separate coherent change; existing vertical coordinates remain
unchanged here.

Native column-divider artwork now uses the authored `gy0:xian2` image
(2x24, atlas position 979,0), not the identically named `MultiList0`
image. Oiram `OLMultiColumnList::populateRenderCache` at
`0x00091c7c..0x00091d13` accumulates column pixel widths from the
render-area left minus half the image width and one further pixel.
Each divider therefore occupies X `body_left+sum(column_widths)-2`
through `body_left+sum(column_widths)`, over the current body height.
The early guard at `0x00091be6` checks column count, not row count:
empty lists retain their dividers. The renderer submits these images
before row separators (`0x00091d15` onward), selection
(`0x00091f33`) and hover (`0x00091f99..0x00092005`). The p7 renderer
preserves that order and the body clip, so the overflowing final divider
cannot paint over the scrollbar. Sprite capture retains the full atlas
UV rectangle independently of the template widget's height.

All 56 menu tests pass, including the new three-scale divider position,
layer order, overflow clip, empty-category and canonical no-op regression.
Affected all-target checks, binary build, formatting and whitespace checks
pass. Owned original-asset PID 95815 at 2560x1782 verified both populated
lists, selected-row popups and empty categories. The divider remains visible
in the empty body and beneath row highlights; popup opening/cancellation
preserves party, inventory and money. No use/equip/discard/save command
was sent. All ten user saves and fixture 96 remained hash-identical.
The process, fixture, helper, configuration and credentials were removed;
screenshots, the comparison crop and logs remain in session artifacts.

#### Native list header and vertical geometry

Owned `OIRAMLOOK.dll` and `CEGUIBase.dll` disassembly establishes the complete
vertical geometry for both `PropertyList` (`377, 35, 306, 189`) and Equipment
`List` (`379, 35, 304, 135`), using the `system` dynamic font (`simsun.ttc`,
Size 13; `CEGUIBase.dll` `0x0b6acd..0x0b6b23` computes `d_lineSpacing = 14.828125`
and `d_height = ascender`):

- **Row height (`OLDefaultItem::getPixelSize`, `0x090580..0x090634`):**
  `PixelAligned(d_lineSpacing) + rowSegHeight(4) + ItemHeightExtent(8)` =
  `15 + 4 + 8 = 27px`.
- **Header rectangle (`performChildWindowLayout`, `0x093ad0..0x093c69`):**
  `(list.x + 2, list.y + 2, list.w - 36, PixelAligned(1.5 * d_lineSpacing))`
  (`22px` height at 1x/1.5x/2x).
- **Header artwork (`OLListHeaderSegment::renderSegmentImagery`, `0x081a30..0x081e3d`):**
  clipped to the header rectangle; draws `gy0:xian2` (`2px` wide) at
  `seg_right - 2` (aligning with the body column dividers) and centers each
  `37x17` label image (`zi0:mingcheng` + `zi0:shuliang` for Property;
  `zi0:mingcheng` + `zi0:dengji` for Equipment) inside `[seg_left - 5, seg_right]`
  (`img_x = seg_x + (seg_w - 42) * 0.5`, `img_y = header.y + 2.5`).
- **Header bottom separator (`OLMultiColumnList_render`, `0x091d15..0x091d76`):**
  draws `gy0:xian` (`4px` tall) at `y = list.y + 24..28` across `list.w - 34`.
- **Split hit/page vs paint vertical areas:**
  `getListRenderArea` (`0x093450..0x093560`) starts at `top = list.y + 28`
  (`63`) and ends at `bottom = list.y + list.h + 2` (`page_h = list.h - 26`:
  `163` for Property / `6` full rows, `109` for Equipment / `4` full rows),
  which governs `configureScrollbars` (`0x076e10`), page/step/thumb sizing,
  `onMouseClicked` containment, and unshifted `getItemAtPoint` (`0x077360`)
  row hits. `OLMultiColumnList_render` subtracts `4px` from `bottom`
  (`0x091c34`, `paint_h = list.h - 30`: `63..222` / `63..168`), draws row
  separators `gy0:xian` at `body.y + (row + 1) * 27 - scroll_y - 4`
  (`0x091d8b..0x091e55`), and adds `+2px` to row brush and cell paint origins
  (`0x091e99`, `body.y + row * 27 - scroll_y + 2`). `OLDefaultItem::draw`
  (`0x090640..0x090755`) offsets cell text by `ItemHeightExtent - (lineSpacing - fontHeight) * 0.5`
  (`+6px` in `game_menu.p7::list_cell`).

All 68 `pal4_game_menu_ui` tests (including the new 3-scale
`native_list_header_and_vertical_geometry_separate_paint_and_hit_origins`
regression and updated pre-header coordinate assertions), `cargo check`,
`cargo build`, `cargo fmt --all -- --check`, and `git diff --check` passed.

Authenticated original-asset acceptance with owned PID 21000 at 2560x1782
verified rendered `名称`/`数量` (Property, 6 rows) and `名称`/`等级`
(Equipment, 4 rows) headers, aligned splitters, header bottom separator,
centered row text inside `xuanzhekuang`, inert header clicks (`y = 45`),
working unshifted row-0 top hits (`y = 63.5`), unchanged canonical state and
script globals, clean engine log, and identical SHA-256/mtime fingerprints for
all user saves, user config, and owned resources. The owned process, fixture,
private config, discovery credentials, and helper were removed; logs and
screenshots remain.

Property and equipment details now follow real row hover, not only clicks.
The original builders bind `EventHoverRowChanged` at `0x0047052e` and
`0x0044ea48`. The property callback `0x00472830` obtains `getHoverItem`
through `0x00472ce0`, then refreshes description/effect text and its model
through `0x00472d10` / `0x00472f70`. The equipment callback at `0x004522b0`
similarly calls `0x00452260`, then `0x00451430` / `0x00451e20` for details
and preview. CEGUI's `MultiColumnList::onMouseMove` at RVA `0x00078790`
updates the hover-row cursor when the pointer reaches another row.

The p7 menu tracks hover separately from click/keyboard selection.
Pointer motion over an actual clipped row updates the description, effect
and model together without opening an action popup or mutating game state.
Keyboard navigation/quick-use takes over from the displayed row, and a
stationary pointer does not immediately undo that navigation. Category
changes initialize the first available hover row. Equipment character changes
rebuild that cursor as documented below; the property screen has no character controls.
Inventory shrink rejects a nonexistent hover index. Modal actions and
captured scrollbar/model drags cannot change the
underlying hovered detail. This slice does not claim complete parity of
native hover/selection artwork or all null-hover/window-leave transitions.

All 26 menu/UI tests pass, including focused property/equipment cases at
1x/1.5x/2x for hover-only detail changes, separate click selection, keyboard
handoff under a stationary pointer, renewed pointer motion, modal capture,
category reset and full persistent-state preservation. Affected all-target
checks, binary build, formatting and whitespace checks pass.
Live authenticated 2560x1782 Q01/Q01 acceptance confirms click-free switches
between original properties 3004/3000 and weapons 3501/3502 (models WTA/WTB),
with matching descriptions, effects and distinct model previews. Keyboard
Up returns to the first property while the pointer stays over the second;
moving again restores its hover details. An open popup retains its own
item's details while the pointer crosses another row. Property stock stays
2/2, equipment stock 1/1, party resources unchanged and money 6754.
Retained screenshots cover these transitions, and the owned log has no
runtime errors. The owned process, temporary configuration/helper,
discovery credentials and unchanged exclusively reserved fixture were
removed.

The list hover artwork now uses that same retained row cursor rather than
independently testing the physical pointer every frame. In the owned CEGUI
`onMouseMove` routine, a blank-space miss returns without changing the row
(`0x00078801..0x00078808`). The Oiram renderer tests each row against the
list's `+0x4c0` hover index, then draws its `+0x700` hover image
(`0x00091f99..0x00092005`). Native `upHoverItem` / `downHoverItem`
(`0x00077b50` / `0x00077be0`) also call `setHoverRowIndex`, so the artwork
must follow keyboard browsing, not remain under a stationary mouse.

Pointer hover is resolved before row artwork/text submission, preventing
a one-frame mismatch with descriptions and previews. Moving into blank
list space retains the last highlighted item; keyboard navigation moves
the highlight together with its details, and modal actions retain the
underlying row instead of erasing its hover art. Category/role reset and
stock-shrink validation still apply. Click-selection artwork remains
separate. Initial-row and pointer-leave behavior are resolved by the later
full setter trace below. Property role-refresh behavior, complete selected/disabled
input semantics and exact list geometry remain separate follow-ups.

All 27 menu/UI tests pass. The new recording test observes actual image
rectangles at 1x/1.5x/2x for both lists: initial-row state, same-frame row
entry, blank-space retention, keyboard movement with stationary pointers,
renewed pointer movement, modal capture and category reset. Full persistent
state stays unchanged. Affected all-target checks, binary build, formatting
and whitespace checks pass. Live authenticated 2560x1782 acceptance uses
original properties 3004/3000 and equipment 3501/3502; saved screenshots and
pixel comparisons of row-artwork strips verify retention, keyboard movement
and modal capture. Modal comparisons use an already-clicked baseline so
selection-brush changes cannot produce false failures. Matching text and
distinct model previews were visually checked. Inventory, party resources
and money remain unchanged; the owned log has no runtime errors. The owned
process, credentials/configuration/helper and unchanged exclusive fixture
were removed, with screenshots retained.

Equipment list numbers now show the selected character's required equip
level, not backpack stock. The native builder at
`0x004507f2..0x00450834` compares the character's level with the equipment's
per-role limit; `0x00450942..0x00450963` formats that limit for the second
column. Incompatible gear uses the literal `"--"` at `0x008a6cd8`, assigned
by `0x00450bd6..0x00450bf2`. Both name and level cells receive the disabled
flag at `0x0045090d` / `0x00450a00`, or unconditional disablement at
`0x00450b74` / `0x00450c59` for the incompatible group.

This flag is not selection: CEGUI's `ListboxItem::isDisabled` at RVA
`0x00047700` reads `+0x1a5`, whereas `isSelected` reads `+0x1a4`.
Oiram's item text renderer at RVA `0x00090663` branches on the disabled
flag. Its list constructor at `0x00091aae..0x00091b07` initializes disabled
text to RGB 0.5 and normal text to black. Property rows use enabled
`OLDefaultItem` construction (`0x00471257`, Oiram RVA `0x00090550`) and
must not turn gray just because their row is selected.

The IDL/Rust menu bridge now exposes the catalog's per-role equip limit
without changing stock or equip permissions. Both equipment cells use gray
only for an incompatible or underleveled character; eligible gear and
property rows retain black text through hover, keyboard selection and
popups. Property numbers still show quantities. The existing popup's Equip
guard remains authoritative; gray rows can still be browsed without
silently equipping or spending inventory. Full native selection behavior,
disabled-row input semantics, row ordering/partitioning and list
header/column geometry remain separate follow-ups.

All 28 menu/UI tests pass, including a new 1x/1.5x/2x matrix of eligible,
underleveled and incompatible roles, exact level thresholds, distinct
per-role limits, stock values different from requirements, both text cells,
selection/hover/modal preservation and unchanged persistent state.
The fixture explicitly retains two recent equipment types; bulk grants
beyond the six-entry New-equipment history would otherwise evict one.
Affected all-target checks, binary build, formatting and whitespace checks
pass. Live authenticated 2560x1782 acceptance shows original weapons
3501/3502 as levels 1/4 with stock 8/9: Tianhe level 1 has one black and one
gray row; Lingsha has gray `"--"` rows; Ziying level 4 has black 1/4 rows.
An attempted disabled Equip changes no resources. Property stock remains
2/2 with black text before/after keyboard selection. Screenshots were
visually checked and cropped glyph pixels distinguish enabled black text
from disabled text; alpha-blended gray over blue artwork is not expected to
produce neutral RGB screenshot pixels. Inventory, party resources and
money 6754 stay unchanged. The owned process, temporary configuration/helper,
credentials and unchanged exclusive fixture were removed; screenshots and
an error-free live log remain.

Pointer-selection artwork is now independent of the keyboard/hover cursor.
CEGUI's list constructor at RVA `0x000743e0` initializes hover to -1 and
selects mode 0 (`0x000744ab`); its mode table at `0x0007698c` maps this to
single-row selection at `0x000767fa`. Original property/equipment items
start unselected. The native left-button handler at `0x00078460` clears
existing selected flags through `0x000772e0` before hit testing, then
dispatches through `0x00077440` / `0x00077530` to set the hit row's
`+0x1a4` flags. Selection therefore appears on press, survives a release
outside, and clears on a blank-body press. Keyboard up/down instead changes
the `+0x4c0` hover index, not the selected flags.

The menu no longer paints an initial white selection brush or moves it
with keyboard browsing. A separate item-identity marker drives that brush;
the existing keyboard/action cursor and completed-click popup latch remain
unchanged. Blank-body presses and category resets clear the marker, modal
capture preserves it, and inventory shrink cannot transfer it to an
unrelated item at the same index. This does not claim complete native
selection parity across every role refresh or inventory-rebuild path.

All 29 menu/UI tests pass. The new image-call test covers both lists at
1x/1.5x/2x: no initial/keyboard-only brush, same-frame press selection,
release outside without activation, independent keyboard hover, blank
clearing, popup capture/cancel, category reset, identity-preserving row
compaction and removal of the marked item. Browsing leaves persistent state
unchanged. Affected all-target checks, binary build, formatting and
whitespace checks pass. Live authenticated 2560x1782 acceptance uses original
properties 3004/3000 and equipment 3501/3502: screenshot strip comparisons
verify keyboard-only browsing, press-before-release selection, release
outside retention and blank-press clearing. Visual inspection confirms
the equipment hover/model on the first row while the second retains the
white pointer-selection brush. Inventory, money and party resources remain
unchanged. The owned process, hash-verified exclusive fixture and temporary
configuration/helper/credentials were removed; screenshots and an error-free
live log remain.

The full native leave trace resolves an initially misleading clear attempt.
Oiram's `OLMultiColumnList::onMouseLeaves` override at RVA `0x000927a0`
calls the base handler and then `setHoverRowIndex(-1)` at
`0x000927ae..0x000927b2`. However, CEGUI's actual setter at
`0x00074759..0x0007475b` rejects negative indices and jumps directly to its
epilogue at `0x000748b0`, before changing row flags/index or dispatching
`EventHoverRowChanged`. The different-child branch in `onMouseMove`
(`0x00078835..0x00078842`) also only calls this guarded setter with -1;
it does not directly clear the stored cursor. Both attempted clears are
therefore no-ops in the owned DLL. `System::injectMouseMove`
(`0x000dea04..0x000dea30`) dispatches leave/enter when its target changes,
but that does not bypass the setter guard. Do not clear the retained
highlight, description or preview merely on a pointer-leave/child transition.

Nonempty native list rebuilds do explicitly establish a first hover row.
The equipment refresh at `0x0044fc40` resets its list at `0x0044fddb`,
then calls `setHoverRowIndex(0)` at `0x0044fe00` when rows exist.
The property refresh at `0x004710f0` either restores an existing row when
its restore flag allows it or sets row 0 at `0x004720ac..0x004720b0`.
Callers such as `0x00472238` and `0x00472ccc` pass false for restoration.
The menu now initializes hover to the first row on tab entry and category
reset, rather than waiting for pointer movement. Empty lists have no
highlight. Automatic party-role repair happens before cursor initialization,
so a forced menu for a sparse party cannot immediately erase the new cursor.
This changes hover artwork only; it does not create pointer-selection art
or activate an action. Equipment character-switch rebuilds are verified
below; the property screen's hidden character controls are documented separately below.

All 29 menu/UI tests pass. Expanded 1x/1.5x/2x recording cases cover initial
hover, forced equipment entry with role 0 absent, populated/empty category
resets, retained artwork/details through blank space, scrollbar, header,
preview and outside-canvas movement, stationary-pointer keyboard handoff,
and modal capture. Full persistent state remains unchanged. Affected
all-target checks, binary build, formatting and whitespace checks pass.
Live authenticated 2560x1782 acceptance uses original properties 3004/3000
and equipment 3501/3502: screenshot strip comparisons verify that first-row
hover already matches pointer entry, movement transfers it to row 2, all
tested leave/child/modal transitions retain it, and keyboard Up returns to
row 1. Category reset restores row 1 and an empty category has no stale
brush. Screenshots were visually inspected; inventory, party resources and
money 6754 remain unchanged, and the live log has no runtime errors.
The owned process, hash-verified exclusive fixture and temporary
configuration/helper/credentials were removed; screenshots and log remain.

Equipment character switches now rebuild the list cursors rather than
leaving a scrolled, pointer-selected row attached to the next character.
The original left/right controls bind callbacks `0x00452360` /
`0x00452430` at `0x0044ebc6` / `0x0044ec2d`. These skip missing or
out-of-team characters, return without refreshing when the resulting
character is unchanged, and call the equipment refresh `0x0044fc40` at
`0x00452409` / `0x004524d9` with the existing category. Both then refresh
details through `0x0044fe70`. The shared character helpers at
`0x004963a0` / `0x004963b0` wrap strictly over 0..3; equipment's role 4
branches handle an invalid/uninitialized sentinel, not an extra aggregate
character reachable through these arrows.

The refresh destroys the previous rows through CEGUI's
`resetList_impl` (RVA `0x000792e0`, item destruction at `0x00079378`)
and directly resets its hover index to -1 at `0x000793f8`. Unlike a
rejected `setHoverRowIndex(-1)` call, this genuinely resets row state.
`onListContentsChanged` (`0x00078350`) configures scrollbars with an empty
document through `0x00076e10`; `setScrollPosition` (`0x00090050`) clamps
the old offset to zero before rows are rebuilt. New items have no selected
flag, and the game explicitly restores hover to row 0 when the rebuilt
list is nonempty (`0x0044fe00`).

The p7 equipment screen preserves its category but resets keyboard/hover
to the first item, clears the pointer-selection marker and resets scroll
offset/drag state when the character actually changes. Empty categories
stay unhighlighted. Keyboard and completed-click arrow input share this
path; modal actions still block it. A cycle that finds no different
present character leaves the view untouched. Preview identity remains
authoritative: changing to a different first item refreshes its model,
without forcibly restarting rotation when the item identity is unchanged.
Property character navigation and inventory-mutation restore paths are
not changed by this slice.

All 30 menu/UI tests pass. A focused 1x/1.5x/2x matrix covers sparse 0/3
parties, New/Weapon category preservation, 6.75-pixel partial scrolling,
independent hovered and pointer-selected rows, modal capture, keyboard and
completed-click left/right switching, empty categories, single-character
no-op cycles, descriptions and full persistent-state equality. Affected
all-target checks, binary build, formatting and whitespace checks pass.
Live authenticated 2560x1782 acceptance uses original weapons 3501..3506
with only Tianhe/Ziying in the party: screenshot comparisons verify E skips
absent characters, clears the white brush, resets scrolling and returns
the highlight to the first weapon; completed left-arrow clicks do the
same in reverse, whereas pressing alone does not. New/Weapon category art
persists, modal E is blocked and an empty Accessory category stays empty.
Visual inspection confirms the description/model changes from the browsed
iron sword back to the first wooden sword. Inventory, money 6754 and party
resources stay unchanged; the live log has no runtime errors. The owned
process, hash-verified exclusive fixture and temporary
configuration/helper/credentials were removed; screenshots and log remain.

The property screen does not share the equipment character selector.
Its constructor `0x00470250` clears EBP at `0x00470275`, then looks up
`PropertyLeftArrowButton` / `PropertyRightArrowButton` at
`0x00470864` / `0x00470885` and passes zero to `Window::setVisible`
at `0x00470883` / `0x00470894`. Import `0x008421bc` resolves to that
visibility setter, not `setEnabled`. Unlike equipment, these controls
are not retained as character buttons or given character callbacks.
The three property action bindings are `use_property`,
`discard_property` and `after_use_property`; the property keyboard
handler at `0x004734c0` handles Escape, Up, Down and Enter, not Q/E.
The p7 property screen now suppresses both arrow draw commands and hit
actions, and ignores Q/E without disturbing hover, pointer selection or
the current role. Equipment switching and explicit item-use targeting
remain unchanged.

`PropertyText` is a category image, not the current character's name.
The native refresh switches through `0x00472150` for categories 0..4,
using the image-name branches at `0x0047188a`, `0x004719ff`,
`0x00471b6b`, `0x00471cd7` and `0x00471e43`; New uses `0x00471f6d`.
Import `0x00842140` is `CEGUI::StaticImage::setImage`, called with
imageset `zi0`. In New/Recovery/Attack/Auxiliary/Material/Story order,
the original images are `xinzenga`, `huifu`, `gongjiwupin`,
`fuzhuwuping`, `cailiao` and `juqing`. The menu captures these six
sprites once and draws the current category at the authored absolute
`PropertyText` bounds `(484,9,92,20)`, including empty categories,
instead of painting a character name over the header.

All 31 menu/UI tests pass. The new 1x/1.5x/2x matrix covers all six title
choices and bounds, populated/empty categories, sparse-party Q/E and
hidden-arrow clicks, retained hover/pointer brushes, action-popup access
and full persistent-state equality. Affected all-target checks, binary
build, formatting and whitespace checks pass. Live authenticated
2560x1782 acceptance with original assets and an exclusively reserved
slot verifies all six distinct titles, no character arrows or name on
the property header, unchanged list/header/details through Q/E and
arrow-region clicks, popup access, and working equipment switching from
Tianhe to Ziying. Screenshot comparisons allow at most one RGB level
for background blending; title artwork and hidden controls were also
visually inspected. Inventory, money 6754 and party resources remain
unchanged, with no runtime errors in the live log. The owned process,
hash-verified fixture and temporary configuration/helper/credentials
were removed; screenshots and log remain. Item-use/equipment cursor
restoration, list geometry/order and rich wrapping are addressed separately
below; popup origin constraints are verified in the later popup follow-up.

Successful property discard now follows the native non-restoring list
rebuild. The confirmation binds callback `0x00473410` at `0x00472ac8`.
That callback obtains the current hover item through `0x00472ce0`
(`0x00842150` imports `getHoverItem`), ignores missing items or a result
other than 1, deletes the property stack, then calls `0x004710f0` with
the current category and restore=false at `0x0047344a..0x00473452`.
The builder calls `resetList` at `0x00471182`, destroying the old rows
and their selected flags and resetting the empty document's scrollbar. It hovers row 0 when
nonempty (`0x004720a3..0x004720b0`); empty lists clear their details via
`0x0047211b`. The old scroll position is reapplied only when restore=true
(`0x004720b6..0x004720cd`).

Do not treat that restore flag as simply preserving the old hover.
The builder saves `getFirstSelectedItem` at `0x00471132`, then obtains
its row with `getItemGridReference` at `0x00471168`. A restoring rebuild
uses that row if still in range, otherwise row 0, and separately
reapplies the scrollbar position. Item-use/equipment callers still
require separate tracing before adopting those semantics.

The p7 action layer requests a list rebuild only after successful
property discard. The menu consumes it before the next list paint,
preserving category but clearing the pointer marker and scroll/drag,
and placing both keyboard and hover cursors on the first remaining row.
Empty categories remain unhighlighted with no stale details/model.
Cancelled and rejected confirmations do not request a rebuild.
Equipment discard and item-use behavior are unchanged by this slice.

All 32 menu/UI tests pass. The new 1x/1.5x/2x matrix covers a scrolled
14-row category at a fractional 36.45-pixel offset, cancellation,
live-permission rejection, successful stack deletion, first-row details,
independent marker clearing, keyboard reset and deletion of the last row.
Persistent-state comparisons match only the intended discard operations.
Affected all-target checks, binary build, formatting and whitespace
checks pass. Live authenticated 2560x1782 acceptance uses original
materials 3127..3140 and attack item 3056: cancellation and pressing
Confirm without release preserve stock; completed confirmation removes
only the 3132 stack, returns to the first material with no white marker,
restores its description/model and leaves the Material category intact.
Keyboard Down then reaches the second row. Discarding the sole attack
item leaves an empty, safe category with its title retained and preview
cleared. Screenshot comparisons and visual inspection pass; only those
two intended stacks are consumed, while party resources, money 6754 and
other inventory remain unchanged. The live log has no runtime errors.
The owned process, hash-verified exclusive fixture and temporary
configuration/helper/credentials were removed; screenshots and log remain.

Successful party-target item use also rebuilds the property list without
restoring its old cursors or scroll, even while the target selector stays
open for another use. The original use handler supplies callback
`0x00472930` to the selector at `0x004728b6..0x004728f0`. That callback
applies the effect, consumes one item at `0x004729e3`, then either
rebinds the remaining property through `0x004c6c60` or closes the
exhausted selector through `0x004b61a0`. Both branches join at
`0x00472a22` and call `0x004710f0(category,false)` at `0x00472a2a`.
Thus retaining the selector does not imply retaining its underlying
property-list selection.

The p7 target-confirmation path now requests the same non-restoring
rebuild after a successful single-target or whole-party use. The menu
resets scroll, keyboard/hover cursors and pointer marking through the
existing rebuild consumer, but the selector retains its original item
ID and remaining stock. Repeated confirmation therefore keeps using
that item, not the newly highlighted first property. Failed uses do
not request a rebuild. The separate `after_use_property` callback at
`0x00472c50` is registered at `0x004703af..0x004703f6`. Its emitter is
SaveWindow closure in adventure mode, not selector cancellation, as
verified in the following dismissal trace.
Keyboard quick-use and equipment mutation refresh are unchanged.

All 33 menu/UI tests pass. The new 1x/1.5x/2x matrix covers both target
kinds in a long recovery category at a 36.45-pixel scroll offset:
each successful use returns the underlying list to row 0 with no
pointer marker, while the retained selector spends the original
non-first item twice and leaves the first item's stock untouched.
Descriptions, keyboard cursor and full persistent-state snapshots
match the authoritative recovery operations. Affected all-target
checks, binary build, formatting and whitespace checks pass.

Live authenticated 2560x1782 acceptance uses original single-target
item 3006 and whole-party item 3004 in an isolated recovery fixture
with 9999 HP/MP caps so both uses remain eligible. Screenshot
comparisons and visual inspection verify first-row highlighting and
scroll reset beneath the retained selector, marker clearing,
exhaustion closure, restored first-row description/model and subsequent
keyboard Down reaching row 2. Pressing without release spends nothing.
Only the two intended copies of each item are consumed: Tianhe gains
75 MP per single-target use, and Tianhe/Ziying each gain 500 HP per
whole-party use. All other party fields, inventory and money 6754
remain unchanged; the live log has no runtime errors. The owned
process, hash-verified exclusive fixture and temporary
configuration/credentials were removed; screenshots and log remain.

Target-selector cancellation is distinct from successful-use rebuilds.
The constructor binds Close to `0x004b6350` at
`0x004b5eed..0x004b5f29`; its root KeyDown handler dispatches through
`0x004b68d0` to `0x004b68a0`, where Escape scan code 1 invokes the same
virtual hide operation. Both reach selector `0x004b6290(false,0)`,
release its callback/property context through `0x004b62d0`, clear
CEGUI modal state and detach the root through `0x004bad80`. They do not
reopen item actions or rebuild the underlying property list.

The selector root has a KeyDown subscription but no outside-mouse
dismissal subscription; base constructor `0x004ba940..0x004bacad`
loads the layout without installing one. Owned CEGUIBase
`System::getTargetWindow` RVA `0x000df250` routes non-descendant hits
back to the active modal root at `0x000df299..0x000df2b5`. Outside
clicks therefore neither dismiss the selector nor reach the menu below.
The p7 presenter now preserves this capture and dismisses directly on
Escape or a completed Close click. Cancellation preserves category,
fractional scroll, independent pointer marker, hover/details and keyboard
cursor; after a prior successful use, it preserves that use's rebuilt list.

The `after_use_property` string at `0x008aec2c`, referenced through
`0x008aec0c`, instead belongs to SaveWindow's hide path:
constructor `0x0044c490` installs vtable `0x00844790`, whose show/hide
method `0x0044c500` emits the event at `0x0044c59a..0x0044c5b4`
when the game mode is 2. Property callback `0x00472c50` checks that
its window remains attached before handling portable-save item 3182.
This is not evidence for resetting property rows on selector cancellation.
Portable-save return is implemented and verified separately in the
portable-save browser lifecycle trace below.

All 33 menu/UI tests pass, including expanded 1x/1.5x/2x target-1/3 cases
that dismiss a scrolled non-first item using both Escape and Close,
capture outside toolbar clicks and preserve all cursors, brushes, details
and persistent state. Sparse-party close cases still require completed
clicks. Existing repeated-use rebuild and original-item identity checks
continue to pass, as do affected all-target checks, binary build,
formatting and whitespace checks.

Live authenticated 2560x1782 acceptance with owned PID 49165 and original
assets verifies outside capture and direct Escape/Close dismissal at a
fractional scroll offset. List brushes/scroll, description, category title
and subsequent keyboard Down match their pre-selector references.
Comparisons allow at most two RGB levels of background-blending variation.
After one use of original item 3006, Escape preserves the rebuilt first-row
list without reopening the popup; the intentionally changed quantity column
is excluded from that pre-use image comparison. Only its stock changes
from 2 to 1 and Tianhe's MP from 10 to 85; all other party fields,
inventory and money 6754 remain unchanged. The owned process and
hash-verified exclusive fixture/configuration/credentials were removed;
screenshots and log remain.

Property-list Enter opens item actions rather than immediately using an
item. Native key handler `0x004734c0` handles scan code `0x1c` at
`0x0047357d..0x0047359a`, supplies floats `(400,100)` and invokes
popup builder `0x00472270`. That builder obtains the hovered property
through `0x00472ce0` at `0x004722aa`, not the first selected row.
The p7 menu now opens the hovered item's popup at that fixed native
position without changing stock, selection, details or fractional scroll.
Empty categories do not open phantom actions.

The shared popup's native keyboard handler `0x004b46e0` activates its
focused button on Enter through `0x004aec00`; Up/Down delegate through
`0x004af140`. Popup initialization checks button disabled state through
IAT `0x008421a8` (`Window::isDisabled`). The p7 popup now supports
Up/Down focus navigation, skips unavailable actions and dispatches Enter
to the focused Use/Equip or Discard action. Moving or pressing the pointer
over an available action transfers focus, while a stationary pointer does
not undo keyboard navigation. Enter on Discard opens confirmation only;
it never accepts the destructive dialog's default.

The engine previously had no Enter key. `Key::Enter` is appended at script
code 51, preserving every existing concrete key code. Winit maps both main
and numpad Enter, Win32 maps `VK_RETURN`, named automation accepts
`Enter`/`Return`, and the input service exposes the new code to p7.
Existing Space/GamePadSouth quick-use shortcuts are unchanged; their
direct-use behavior is not claimed as native keyboard parity.
Party-selector keyboard controls and equipment-list Enter activation are
verified in the following slices.

All 34 menu/UI tests and the physical main/numpad Enter press/release test
pass. The new 1x/1.5x/2x matrix covers a hovered non-first item at 36.45-pixel
scroll, fixed popup placement, stationary-pointer keyboard handoff,
explicit target confirmation, disabled material Use, inert destructive
Enter and empty categories. Full state comparisons match only the intended
recovery operation. Affected radiance/radiance_scripting/shared/yaobow
all-target checks, binary build, formatting and whitespace checks pass.
Win32 mapping is added but not executed on this macOS host.

Live authenticated 2560x1782 acceptance with owned PID 50874 and original
assets verifies named Enter/Return through the actual engine-to-p7 bridge.
Screenshots confirm popup `(400,100)`, Up/Down focus artwork and pointer/
keyboard handoff, the explicit party selector, both discard confirmations
and safe empty Story-category activation. Only original item 3006 changes
from two copies to one and Tianhe's MP from 10 to 85; all other party
fields, inventory and money 6754 remain unchanged. The live log has no
runtime errors. The owned process, hash-verified exclusive save fixture,
configuration and discovery credentials were removed; screenshots/log remain.

The party selector now accepts native Left/Right and Enter. Its KeyDown
wrapper `0x004b68d0` dispatches through `0x004b68a0` to
`0x004aed90`: scan codes `0xcb`/`0xcd` cycle buttons through
`0x004aeef0`/`0x004aee70`, wrapping and skipping hidden/disabled
controls, while `0x1c` clicks the focused button through `0x004aec00`.
The selector's refresh repopulates its listener with present-role buttons
at `0x004b64fe..0x004b650a`; the Close control is not part of this cycle.
Role-panel refresh `0x004b5710` does not disable dead-role buttons, so
present dead members remain focusable rather than being silently skipped.
Existing authoritative target eligibility is unchanged: confirming a dead
member cannot consume an item.

Refresh `0x004b6360` resets the listener index to zero at `0x004b63a9`.
After a keyboard action, wrapper `0x004b68e4` reapplies the listener's
focus artwork. Thus successful repeated use retains the original item
but returns keyboard focus to the first present selector member, not the
previously confirmed target. The p7 implementation follows that lifecycle
and shares one eligibility-checked confirmation path between pointer and
keyboard input. Moving/pressing a role overlay transfers pointer focus;
stationary pointer coordinates do not override subsequent keyboard focus.
Keyboard focus uses the original hover artwork, and an unrelated held
mouse button does not turn it into pressed artwork.

All 36 menu/UI tests pass. New 1x/1.5x/2x cases cover sparse two-/three-member
parties, single-target and whole-party recovery, absent-role skipping,
focusable dead members with rejected confirmation, both wrap directions,
pointer/keyboard handoff, first-member repeat reset and stock exhaustion.
Full state snapshots match the authoritative recovery operations.
Permission revocation and no-effect Enter also preserve stock. Affected
all-target checks, binary build, formatting and whitespace checks pass.

Live authenticated 2560x1782 acceptance with owned PID 52043 uses present
roles 0/2/3 with role 2 dead. Screenshots and region comparisons verify
focus artwork, wrapping through the packed panels, stationary-pointer
handoff and selector closure on exhaustion. Four uses of original item 3006
give Tianhe three 75-MP gains and Ziying one; two uses of whole-party item
3004 give each living member 1000 HP total while the dead member stays at
zero. Only those two intended stocks are exhausted; every other inventory
and party field and money 6754 remain unchanged. The live log has no runtime
errors. The owned process, hash-verified exclusive save fixture,
configuration and discovery credentials were removed; screenshots/log remain.

Equipment-list Enter also opens the hovered item's actions at `(400,100)`,
not an immediate equip transaction. Native equipment key handler
`0x00452e10` handles scan code `0x1c` at `0x00453059..0x0045307d`;
in list-focus mode it passes that fixed point to popup builder `0x00452850`.
The builder calls hovered-equipment getter `0x00452260` at `0x0045287e`.
That getter uses IAT `0x00842150` (`getHoverItem`) at `0x00452263`,
then resolves item userdata at offset `0x138`. No hovered item means no
popup. The mouse callback `0x00452290` uses the same builder with the
event position instead.

The p7 Enter path now handles both property and equipment lists, capturing
the current tab, hovered item and character before opening the shared
popup. Opening/cancelling does not equip or rebuild the underlying list.
Explicit focused Enter uses the existing authoritative equip transaction;
unavailable Equip is skipped, while Discard still requires its separate
completed confirmation. Character/tab shortcuts cannot change the captured
action while the popup is open.

All 37 menu/UI tests pass. The new 1x/1.5x/2x matrix covers characters 0/3,
allowed and unavailable equipment, independent hovered/keyboard-selected
rows, a fractional 33.75-pixel equipment scroll, fixed popup placement,
cancel preservation, modal capture, canonical equip state, destructive
Enter safety and empty accessory categories. The equipment viewport is
135 pixels high, so its half-wheel increment is 6.75 pixels rather than
the property viewport's 9.45. Affected all-target checks, binary build,
formatting and whitespace checks pass.

Live authenticated 2560x1782 acceptance with owned PID 53400 and original
assets verifies the popup, fractional-scroll cancellation and captured
character/tab. Explicit Enter equips original sword 3504 only to Tianhe,
reducing its stock from two to one; saved equipment and complete inventory
match. Ziying at level 1 cannot equip that level-14 sword: popup navigation
skips Equip, and another Enter cannot accept Discard. Empty accessory Enter
is inert. All party resource fields and money 6754 remain unchanged.
The live log has no runtime errors. The owned process, hash-verified
exclusive fixture/result saves, configuration and discovery credentials
were removed; the baseline save is unchanged and screenshots/log remain.

This verifies the current list-browsing Enter path, not the native
equipment keyboard-focus modes. Native Up at row zero transfers focus to
the character/header arrows through `0x004530b0(true)`; Down returns to the
list, and Left/Right in header focus activate character arrows. Enter is
inert in header focus. Tab transfers to the equipped-slot listener at
`0x00452e4c..0x00452ec6`; its Enter path
`0x00453267..0x00453286` activates the selected equipped-name control.
Header and equipped-slot focus, plus equipment Discard, Equip and Unequip
callback refresh, are verified in the following slices. Native row
ordering/partition remains separately unfinished.

Successful equipment Discard rebuilds the list without restoring scroll
or hover. Native confirmation callback `0x0044fba0` returns immediately for
cancel result 2 at `0x0044fba9..0x0044fbab`; confirmation removes one copy at
`0x0044fbfd` and calls rebuild `0x0044fc40` at `0x0044fc12`.
Rebuild calls `resetList` at `0x0044fddb`, then `getRowCount` and
`setHoverRowIndex(0)` at `0x0044fdf2..0x0044fe00` when rows remain.
The callback refreshes details from the newly hovered equipment at
`0x0044fc19..0x0044fc33`, not the discarded item.

The shared p7 successful-discard notification now also applies to equipment.
Before the next list paint, it resets keyboard cursor, hover and scroll to
the first row and clears the pointer-selection marker. This applies both
when another copy keeps the row present and when removing the final copy
removes the row. Empty categories clear list hover and item details.
Cancellation and rejected transactions preserve their prior browsing state.

All 38 menu/UI tests pass. New 1x/1.5x/2x cases cover a hovered non-first
row at 33.75-pixel scroll with a different keyboard cursor, cancelled and
permission-rejected confirmation, one-/two-copy stocks, subsequent keyboard
Down and empty headgear-category activation. Full persistent-state snapshots
match only the canonical discard operations. The test layout now includes
the previously unused Head category control. Affected all-target checks,
binary build, formatting and whitespace checks pass.

Live authenticated 2560x1782 acceptance with owned PID 55024 and original
assets verifies retained scroll/brush/details on cancellation, first-row
reset and marker removal after discarding sword 3504 from stock 2 to 1
and then to 0, and keyboard Down starting from the reset first row.
Discarding both copies of original headgear 3558 clears its list and details;
Enter on the empty category is inert. Image comparisons allow at most two
RGB levels of background-blending variation. Saved inventory matches exactly,
all equipped slots remain unchanged, and every party resource field and money
6754 are unchanged. The live log has no runtime errors. The owned process,
hash-verified exclusive fixture/result saves, configuration and discovery
credentials were removed; the baseline save is unchanged and screenshots/log
remain.

Equip and Unequip must not blindly share this refresh policy. Native Equip
callback `0x0044f970` rebuilds at `0x0044fa0d` but then passes the original
equipped definition to `0x0044fe70` at `0x0044fa1c`. That helper updates
character information and item details through `0x00451430`, not the preview
helper `0x00451e20` used by the hover callback `0x004522b0`.
The resulting detail/preview lifecycle is verified in the following slice.
Equipped-name Unequip callback `0x00452500` instead saves scroll and hover at
`0x0045257a..0x0045259b`, rebuilds at `0x004525a3`, then restores both via
`setScrollPosition`/`setHoverRowIndex` at `0x004525b6..0x004525c0`.
These paths, native row ordering and legacy Space/GamePadSouth convenience
refresh behavior are not certified by the Discard slice.

Successful popup Equip now follows the native callback's split refresh:
reset keyboard cursor, list hover, scroll and selection marker to the first
row, recreate that row's preview, then retain the newly equipped item's
description/effects rather than overwriting them with the first row's.
Rebuild `0x0044fc40` clears the preview through `0x00452b50`, resets the
list, and sets hover zero. Hover callback `0x004522b0` refreshes details
through `0x00451430` and preview through `0x00451e20`. Equip's final
`0x0044fa1c` call replaces the details with the equipped definition but
does not replace that first-row preview. The p7 implementation uses a
one-shot successful-equip notification and an independent retained detail
item; failed/rejected equip and popup cancellation do not rebuild.

The retained details last until an actual hover refresh or list/character
rebuild. Original CEGUI `MultiColumnList::onMouseMove` at RVA `0x78790`
compares the new row against current hover at `0x7881b..0x78823` and does
not dispatch a hover update for same-row motion. Therefore moving inside
row zero, leaving/reentering that same row and opening/cancelling its popup
preserve the equipped item's details, even when Enter now targets row zero.
Keyboard navigation to another row or pointer entry into another row
restores ordinary hover-driven details. Character/category changes and
successful Discard clear the retained item. Legacy Space/GamePadSouth
direct-equip actions keep their previous browsing/feedback behavior rather
than silently adopting the native popup rebuild; they clear any obsolete
retained details after their own successful operation.

All 39 menu/UI tests pass. New 1x/1.5x/2x cases cover a hovered non-first
item at 33.75-pixel scroll with an independent keyboard cursor, live
permission rejection, cancellation, one-/two-copy equipment stocks,
canonical replacements and returned old weapons. They check first-row
preview identity separately from the retained equipped description, including
an item no longer in backpack stock, same-row pointer motion, first-row popup
target/cancellation, keyboard/pointer handoff, role/category rebuilds,
subsequent Discard and an empty category. Full persistent-state snapshots
match only the intended authoritative transactions. All existing tests,
affected all-target checks, binary build, formatting and whitespace checks
pass.

Live authenticated 2560x1782 acceptance with owned PID 56571 and original
assets verifies cancellation retention, first-row reset and preserved item
3504 details after equipping its last backpack copy. The displayed preview
remains first-row wooden sword 3501, while description and equipped-name
control identify the newly equipped iron sword 3504. Same-row pointer
motion and first-row popup cancellation preserve that split; keyboard
navigation, character/category rebuilds and Discard refresh details as
expected. Region comparisons allow at most two RGB levels of background
blending variation. Four explicit swaps (3504, 3501, 3502, 3503) affect only
Tianhe; one subsequent Discard removes one returned 3501 copy. Saved
inventory and every equipped slot match the expected transfers, all party
resource fields and money 6754 are unchanged, and the log has no runtime
errors. The owned process, hash-verified exclusive fixture/result saves,
configuration and discovery credentials were removed; the baseline save
is unchanged and screenshots/log remain.

This verifies Equip callback refresh within the existing grouped-backpack
list, not native equipment row ordering/partition, comparison-stat
presentation or empty-list preview fallback. Those remain separately scoped.
Unequip restoration and header/equipped-slot focus are verified in the
following slices.

Completed equipped-name Unequip now follows native callback `0x00452500`:
save scroll and hovered row index, clear/rebuild the list, restore scroll
through `setScrollPosition` at `0x004525b6` and the old index through
`setHoverRowIndex` at `0x004525c0`. It does not restore pointer selection or
find the previously hovered item by identity. Returning equipment can
insert a row above that index, so the restored row's description and preview
can legitimately change while its screen position stays fixed.

The p7 handler now processes completed slot clicks before painting item rows,
details and character information. Only a successful authoritative Unequip
clears the selection marker and retained Equip detail, restarts the restored
preview, and synchronizes keyboard browsing to the restored hover. Scroll
retains its fractional value, subject to normal bounds clamping. If old hover
was negative and the returned item creates the category's first row, the
rebuild's first-row hover survives: native CEGUI rejects the later negative
restore. An unrelated empty category stays empty. Incomplete clicks, rejected
transactions, empty equipped slots and forbidden weapon clicks do not rebuild
or mutate state.

The weapon restriction is independently confirmed by original equipped-name
refresh `0x004511b0`: `0x004513ee..0x00451404` calls IAT `0x008421c0`
(`Window::setEnabled`) with false for the first control and true for occupied
nonweapon controls. Empty controls are disabled at
`0x00451339..0x00451341`. The p7 implementation retains this restriction.

All 40 menu/UI tests pass. The new 1x/1.5x/2x matrix covers insertion above a
fractionally scrolled viewport, increasing an existing stack, a returned item
excluded by the active category, an empty matching category gaining its first
row and an unrelated empty category. It verifies completed-click-frame details,
hover index rather than old item identity, marker removal, preview identity,
keyboard Down from the restored row, incomplete-click/permission/weapon safety
and repeated empty-slot clicks. Full persistent-state snapshots match the
canonical Unequip transaction, including instance and grant history. Affected
all-target checks, binary build, formatting and whitespace checks pass.

Live authenticated 2560x1782 acceptance with owned PID 57901 and original
assets verifies headgear 3558 returning above the scrolled viewport while
retaining the old row index and fractional offset, clearing its selection
marker and advancing keyboard Down from the restored row. A second member's
3558 return increments the existing stack without changing row identities.
Body 3586 returned while browsing weapons leaves that filtered list unchanged;
feet 3622 returned while browsing empty accessories leaves the category empty.
Incomplete slot presses and weapon clicks do not mutate inventory. Image-region
comparisons allow at most two RGB levels of background-blending variation.
Saved inventory and all equipped slots match exactly, all party resource fields
and money 6754 are unchanged, and the live log has no runtime errors. The owned
process, hash-verified exclusive fixture/result saves, configuration and
discovery credentials were removed; the baseline save is unchanged and
screenshots/log remain.

This verifies refresh in the current grouped-backpack representation, not
native row ordering/partition, comparison-stat presentation or empty-list
preview fallback. Header/equipped-slot focus is verified below.

Equipment list/header directional focus now follows original KeyDown handler
`0x00452e10`. Up on hovered row zero enters header mode through
`0x00452f26..0x00452f2a`; repeated Up there is inert. Left/Right are consumed
without paging in list mode (`0x00452fdb..0x00453056`), but activate the
corresponding actor arrow in header mode. Header Enter is explicitly rejected
at `0x0045305e..0x00453063`. The prior equipment page shortcut was removed;
property paging and legacy Space/South direct actions remain unchanged.

Header entry highlights the right arrow (`0x004530da..0x004530f5`).
Directional actor activation clears the opposite arrow and retains header
focus even though a changed actor rebuilds browsing at row zero
(`0x00452fe9..0x0045304a`). Actor traversal still skips absent members and
wraps through the current four-member implementation. Pointer motion can
change list hover/details without clearing this independent header state:
the hover callback `0x004522b0` only refreshes details/preview. Down from
header clears both arrow highlights and sets hover zero
(`0x00452f69..0x00452f7a`); it does not explicitly scroll. The inspected CEGUI
`setHoverRowIndex` at RVA `0x00074730` changes row art and emits its event,
without ensuring visibility. A manually scrolled viewport can therefore
retain its fractional offset while Enter targets offscreen row zero.

List-listener activation calls `0x004530a0`, resetting header mode through
`0x004530b0(false)`; its vtable starts at `0x008448a4`. Category changes
reattach that listener at `0x0045233f..0x00452353`; actual pointer/Q/E actor
changes remove/readd it at `0x004523ac..0x004523f4` and
`0x0045247c..0x004524c4`. Those paths and menu/tab resets return to list mode.
The native handler checks row count before directional/header Enter handling
(`0x00452ec9..0x00452ed9`), so an empty category cannot enter header mode.
No new key mapping or persistent-state mutation is needed for this slice.

All 41 menu/UI tests pass, with affected all-target checks, binary build,
formatting and whitespace checks. The new 1x/1.5x/2x test covers list
Left/Right inactivity, Up/Down transitions, inert header Enter, independent
pointer hover, sparse-party wrapping, modal capture, preserved fractional
scroll, pointer/category/Q/E focus resets, empty categories, unchanged
property paging and full persistent-state equality. Existing equipment
refresh tests now reach row five with five native Down presses instead of
the removed Right-page shortcut.

Live authenticated 2560x1782 acceptance with owned PID 59618 and original
assets verifies right-arrow focus art, both actor directions and wrapping,
pointer detail updates without leaving header focus, header Enter capture,
Down returning to the row-zero popup without moving the fractionally
scrolled scrollbar, pointer/category/tab resets and empty-category safety.
Stable name/row/description controls and scrollbar foreground regions match
exactly where no change is expected; animated background/frame-gap pixels
are excluded. Saved inventory, every equipped slot, party resource fields
and money 6754 are unchanged. The log has no runtime errors. The owned
process, hash-verified exclusive fixture/result saves, configuration and
discovery credentials were removed; the baseline save is unchanged and
screenshots/log remain.

Tab/equipped-slot navigation is verified in the next slice.
Comparison-stat presentation, native row ordering/partition and empty-list
preview fallback remain separately unverified.

Tab/equipped-name navigation now follows native list handler
`0x00452e4c..0x00452ec6` and slot listener `0x00453130..0x00453489`.
Tab overlays the slot listener only when an occupied nonweapon control is
enabled. Entry and keyboard Enter restart at the first enabled control in
the raw `ImageRoleEquip1..6` array (`0x004532a0..0x00453359`).
Weapon and empty controls stay disabled. With none left, the listener
returns to list mode. Tab from slot mode pops that listener without
rebuilding the inventory or changing its hover, pointer marker, details,
preview or fractional scroll.

Native initialization has two distinct index orders. Controls 1..6 receive
script equipment positions `[0,2,3,1,4,5]` at
`0x0044e950..0x0044e9b2`: weapon, body, feet, head and the two accessories.
The navigation vector is deliberately registered as controls
`[1,2,5,4,3,6]` at `0x0044f5da..0x0044f63b`, corresponding to the left
column followed by the right column. Up/Down delegate through
`0x004af140` to `0x004aee70` / `0x004aeef0`, wrapping in that vector and
skipping disabled controls. Left/Right move between vector indices 0/3,
1/4 and 2/5, rejecting a disabled partner without horizontal wrapping
(`0x004531d5..0x00453264`).

Importantly, activation and Enter do **not** use that vector. Enter
`0x0045326c..0x0045327a` indexes the raw control array with the current
numeric index, then invokes its click callback; it subsequently restarts
first-enabled focus. Consequently a navigation-highlighted feet control
(vector index 4) targets the first accessory (raw index 4), and a
navigation-highlighted first accessory (vector index 2) targets feet
(raw index 2). A freshly activated feet-only control instead starts with
raw index 2 and can be removed immediately. Navigating first changes
that index. The p7 implementation preserves this evidenced native quirk,
rather than silently making Enter spatially intuitive. Disabled/empty
raw targets are inert but still restart first-enabled focus.

Pointer focus is also separate from forced-hover artwork. Base MouseMove
`0x004af050` and the slot-specific callback `0x00453440` clear forced
highlights without retargeting the numeric index; MouseButtonUp
`0x004af0e0` sets the index in navigation-vector order. Constructor
`0x004aef70` subscribes these to IAT `0x00842118`
(`EventMouseMove`) and `0x00842104` (`EventMouseButtonUp`); the additional
slot MouseMove hook is installed at `0x004533b0`. Pointer motion over a
different slot therefore must not redirect keyboard Enter. Mouse release
can retarget even without a completed click, but Unequip still requires a
completed click or explicit Enter and rechecks authoritative permissions.

Tab entry clears header arrow artwork without clearing the underlying
header-focus flag. Popping the slot listener does not reactivate/reset the
list listener (`0x004ae810`), so a header-to-slot-to-header round trip leaves
Enter inert until Down returns to list mode. Category, actor and menu/tab
rebuilds reset slot focus. Keyboard Unequip shares the verified canonical
transaction and numeric-hover/fractional-scroll restoration with pointer
Unequip; only explicit keyboard activation restarts first-enabled slot
focus afterward.

`Key::Tab` is appended at script code 52, preserving existing key codes.
Winit maps physical Tab, Win32 maps `VK_TAB`, the named parser accepts
case-insensitive Tab, and the scripting service forwards code 52. The
physical/named menu-key press/release test passes on macOS; Win32 mapping
has not been executed on this host.

All 43 menu/UI tests pass, including new 1x/1.5x/2x tests for wrap/skip,
horizontal rejection, initial/raw versus navigation indices, permission
rejection, last removal, weapon-only Tab, modal capture, independent
pointer motion/release, unchanged browsing, canonical full-state equality
and category/actor/tab/header restoration. Affected radiance,
radiance_scripting, shared and yaobow all-target checks, binary build,
formatting and whitespace checks pass.

Live authenticated 2560x1782 acceptance with owned PID 61721 and original
assets verifies slot artwork and both native index orders using head 3558,
body 3586, feet 3622 and accessories 3648/3651. Saved inventory and all
equipped slots match each explicit transfer, including highlighted feet
removing accessory 3648, empty raw-target rejection and last-slot return.
Pointer motion does not redirect Enter; incomplete mouse release retargets
without removal; a completed feet click restores browsing and leaves the
native vector-index Enter behavior intact. Tab/header/category/actor/menu
restoration and popup Tab capture also pass. Stable control/marker regions
match exactly where no change is expected. Party resources and money 6754
are unchanged, and the log has no runtime errors. The owned process,
hash-verified exclusive fixture/result saves, configuration and discovery
credentials were removed; the baseline save is unchanged and screenshots/
log remain.

The action popup's final origin-constraint trace is now complete. Both
mouse builders pass the event point into the shared popup
`0x004b4460`; keyboard activation keeps the verified `(400,100)` point.
After sizing at `0x004b4760`, the shared builder calls
`Window::screenToWindow(Vector2)` via IAT `0x00842340` at
`0x004b4491`, then `Window::setPosition(Vector2)` via IAT
`0x00842028` at `0x004b449f`. These resolve to CEGUIBase RVAs
`0x000f2510` and `0x000f1620`. The conversion subtracts the receiving
root's origin and converts according to its metrics mode; it is not an
edge-avoidance operation.

The complete setter chain is CEGUIBase RVAs `0x000f1620` ->
`0x000f45a0` -> `0x000f59d0` -> `0x000f5650`. The unified-area updater
compares/clamps the pixel **size** against the window's min/max sizes at
`0x000f57a4..0x000f580d`, but copies the supplied origin unchanged at
`0x000f5897..0x000f58ad`. Its moved notification does not constrain the
origin either: OIRAMLOOK's `OLStaticImage` vtable at RVA `0x00169318`,
slot `+0x40`, forwards through `0x0013606a` / import `0x001651b8`
to `Window::onMoved`, CEGUIBase RVA `0x000f6d10`, which invalidates
rendering and dispatches the event without changing the position.

The owned `layouts/menuWindow.xml` confirms `PanelMenu` is
`OiramLook/StaticImage`, not a draggable FrameWindow. Its authored width
is 76; `BtnModel` is `(6,5,63,28)` with `ClippedByParent=False`.
Two cloned actions give the existing 66-pixel panel height. Nothing in
this path implements the p7 popup's former X `[0,724]` / Y `[0,458]`
clamp or reserves the toolbar's Y 524 boundary. `ItemActions::open`
therefore now preserves the supplied origin; painting and hit testing
continue to share that position. This removes an unsupported constraint,
not a newly discovered in-game route to arbitrary screen coordinates:
current inventory-row clicks and keyboard points already fit inside the
former bounds. Parent clipping and subpixel raster alignment are distinct
from origin constraints and are not certified by this slice.

All 44 menu/UI tests pass. The new shared-builder regression covers both
tabs at 1x/1.5x/2x, including a toolbar-overlapping origin, negative and
screen-edge origins, exact painted label positions, a completed Discard
click at the unmodified position, modal toolbar capture, cancelled
confirmation and full persistent-state equality. Off-list points are
explicit test injection, not claimed reachable inventory interactions.
The affected yaobow all-target check, binary build, formatting and
whitespace checks pass.

Live authenticated 2560x1782 acceptance with owned PID 63812 and original
assets verifies reachable property `(650,218)` and equipment `(650,165)`
event-point popups, fixed keyboard `(400,100)` popups, fractional-scroll
preservation, disabled Equip rejection, action hit regions and cancelled
Discard capture. Non-selection list foreground regions match exactly;
rows intentionally changed by pointer selection are excluded from that
comparison. Saved inventory, every player's gear/resources, recency,
instance counter, menu grants, script globals and money 6754 are unchanged.
The initial scene transition exceeded the agent's five-second reply
timeout but completed; subsequent state/save/input checks were responsive.
The game log has no panic/error/runtime-error records. The owned process,
exclusive fixture/result saves, configuration, helper and discovery
credentials were removed after hash verification; every pre-existing save
is unchanged and screenshots/log remain.

### Equipment comparison stat runs

The original equipment detail updater `0x00451430` copies current role
stats, temporarily replaces one equipment slot, recomputes projected
stats, then restores the original slot and recomputes again
(`0x00451958..0x00451990`). Each of the ten displayed deltas is
projected minus current: physical, toughness, speed, luck, will, then
water, fire, thunder, air and earth. Candidate eligibility requires a
positive per-role minimum level at item `+0x168+role*4` and a role level
meeting that minimum. An incompatible, under-level or absent candidate
leaves the baseline alone; comparison is not an inventory-ownership or
menu-action permission check.

The format strings at `0x008a6d90`, `0x008a6d18` and `0x008a6d10`
specify a black current-value run with one leading space, immediately
followed by a signed delta when nonzero. Positive deltas are opaque
RGB `(20,84,208)` blue, negative deltas `(204,48,0)` red; both runs use
`systemBold`. There is no intervening space and no neutral suffix.
The owned EquipmentWindow layout uses 72x23 `OiramLook/FormatEditbox`
controls: the first five start at X 189 and Y 392/417/442/467/492;
the elemental five at X 283 and Y 391/417/442/468/493.

Replacement helper `0x0042e5e0` first finds an already-equipped matching
native instance identifier (`item+0x190`), not merely its definition ID.
Otherwise `0x0042e540` selects weapon/head/body/feet, or the first empty
accessory slot, falling back to accessory slot 4 when both are occupied.
A backpack copy matching the definition in accessory slot 5 must still
compare against slot 4 when both slots are full. The actual Equip callback
also uses this helper and immediately writes the returned position, with
no additional accessory chooser; see the action verification below.

`IPal4MenuState::equipment_comparison_delta` computes the current plain
equipment projection immutably, using the existing equipment-slot policy
and base-plus-equipment stat pipeline. It neither temporarily equips gear
nor changes inventory, instances, resources or recency. The p7 painter
measures the current-value run before placing the colored suffix and
clips both to the authored rectangle. After popup Equip, retained details
refer to the instance just equipped, so comparisons remain neutral even
when the rebuilt row-0 preview is another item. An actual hover change or
role/category rebuild restores ordinary candidate comparison.

All 48 PAL4 menu tests pass, including focused comparisons at
1x/1.5x-letterboxed/2x, eligibility and invalid inputs, full canonical
no-mutation checks, accessory replacement, retained equipped details and
hover/role handoff. The affected all-target check, binary build,
formatting and whitespace checks pass. The preceding UI-host pixel
alignment slice also passed all 13 UI-host smoke tests.

Clean original-asset acceptance with owned PID 79294 at 2560x1782
verified Tianhe's current physical 168 with red -8 for item 3501, blue
+12 for 3503 and blue +24 for 3504. Item 3506 requires level 19 and
shows no delta at level 14. Actually equipping 3504 produces physical
192 and neutral retained details; changing hover restores red -24 and
changing role resets the comparison. Pixel-color checks verify the
colored and neutral runs in the real renderer. Canonical before/after
snapshots match exactly except the intended equipment-instance,
inventory and derived-stat transfer. Every pre-existing save remains
hash-identical. The owned process, exclusive fixture/result saves,
credentials, configuration and temporary helpers were removed; the clean
log contains no panic/error/runtime-error records.

This slice covers numeric comparison for the current grouped plain-gear
model, not native row partition/order, forged-instance modifiers or
general FormatEditbox wrapping/punctuation. The same native updater's
portrait eligibility tint is verified separately below.

### Normal backpack equipment level ordering

The normal-category branch of the original Equipment builder
`0x0044fea0` collects instances at `0x00450264..0x0045037b`.
The selected role's requirement is `item + 0x168 + role*4`:
`0x004502dd..0x004502f8` routes zero-limit items into the incompatible
vector. Already-equipped instances take a separate branch through
`0x004502fa..0x0045031e`; remaining compatible instances enter either
the eligible or underleveled vector after the current-level comparison
at `0x00450320..0x00450364`.

The builder sorts both compatible vectors through `0x00453660`,
called at `0x004504b3` and `0x004504c5`. Its comparator
`0x00453910..0x00453934` reads the two selected-role requirements and
returns strict signed less-than. This is ascending required level, not
definition ID, price, stock or a calculated stat benefit. The first
render loop emits the compatible rows with their numeric requirements
at `0x0045079f..0x00450a23`; incompatible rows follow with `"--"` and
unconditional disabled styling at `0x00450a30..0x00450c75`.

The current grouped-backpack presentation now uses the read-only
`IPal4MenuState::equipment_item(role, category, index)` lookup for normal
Equipment categories. Positive limits ascend before incompatible rows;
this places eligible levels before underleveled ones at any current
character level without maintaining an independently stale level cache.
Counts, stock, persistent acquisition/instance state and the generic
Property lookup are unchanged. Paint, details, model preview, completed
pointer clicks, Enter popups and the existing Space shortcut resolve
through the same role-aware row helper. Invalid roles/indices return
zero rather than selecting another row.

The normal-category slice initially left New in raw history order;
the follow-up below covers its compatible-row sorting. Its native
collection branch also has distinct front insertions for
incompatible/already-equipped instances; full history/instance and
normal-category equal-level tie behavior remain separate work. The native sort does not establish
an item-ID tie-breaker. This slice retains the current deterministic
tie order rather than certifying it. Full owned/equipped instance rows,
the equipped-instance prefix, forged modifiers and full native
partition/order therefore remain open; no equipped definition is
incorrectly promoted just because a duplicate instance is in the bag.

All 63 menu/UI cases are verified across the full integration run and
focused reruns. The new 1x/1.5x/2x regression uses conflicting ID/level
orders for two roles, eligible/underleveled/incompatible rows, a second
category, matching paint/preview/pointer/Enter targets, and a real
Space equip transaction. It also checks unchanged canonical state and
New history during browsing plus invalid-query guards. The existing
portrait regression now follows role-aware row identities rather than
the former numeric-ID ordering. Affected all-target check, binary
build, formatting and whitespace checks pass.

Owned original-asset PID 5583 verified the actual 3501/3502/3503/3526/3527
weapon rows at 2560x1782. Tianhe shows levels 1/4/9 before the two
incompatible rows; Lingsha instead shows 3526/3527 with levels 1/6
before the three incompatible swords. Visually reviewed screenshots
also verify first-row Enter popups, a disabled second-row Lingsha popup
and return to Tianhe's original order. Party/resources, inventory,
money, leader, quest progress and script globals stay unchanged.
All ten user saves, the real config and the exclusive fixture remain
hash-identical; the owned process, fixture, config, helper and discovery
credentials were removed. Both the initial readiness-timeout attempt
(PID 5466) and the successful run have no engine panic/error records.
Read-only startup observation handled pending state/load replies
without replaying the load.

#### Required-level ordering in New Equipment

The original builder's New branch is selected at
`0x0044ff83..0x0044ff86`. It copies the inventory's New-handle vector
through `0x00450d10`, then resolves each live instance at
`0x0044ffbe..0x0044ffde`. Role-compatible, unequipped instances enter
the eligible/underleveled vectors at `0x0045005f..0x004500a3`.
The New branch jumps from `0x004500d6` to the same sorting block
`0x00450493..0x004504c5` used by normal categories. Both compatible
partitions therefore sort by the selected role's required level through
`0x00453910`, rather than retaining acquisition order.

The read-only `equipment_item` query now applies that existing
required-level sort to New as well. Generic inventory/history queries,
the persisted six-entry acquisition history, counts and Property rows
are unchanged. Paint, details/preview, pointer actions, Enter and the
existing Space shortcut already share this query. This first level-order
slice retained the grouped backpack's deterministic equal-level/incompatible
ordering. The follow-up below establishes New's tie/front-insertion mapping
for distinct definitions; already-equipped prefixes, duplicate instance
rows and forged modifiers remain separate work.

The new three-scale regression failed before implementation, then
passed conflicting recency/level orders for two roles, eligible,
underleveled and incompatible rows, matching paint/preview/Enter/pointer
targets, unchanged history/canonical state and an actual Space equip
of the displayed first item. The full 65-case menu run passed 64;
the dependent color regression still indexed generic recency instead
of the displayed New rows. Its role/level/three-scale rerun passes
after switching that expectation to the role-aware query, verifying
all 65 cases across the full and focused runs. Affected all-target
check, binary build, formatting and whitespace checks pass.

Owned original-asset PID 10720 at 2560x1782 used oldest-first grants
3501/3526/3503/3527/3502, deliberately conflicting with level order.
Tianhe's New first three row crops are pixel-identical to the sorted
Weapon category (3501/3502/3503, levels 1/4/9); Lingsha's first two
match 3526/3527 (levels 1/6). Reviewed screenshots verify the matching
details/models, first-row Enter popups, second-row pointer targets,
Lingsha's level-disabled Equip action and exact Tianhe row restoration
on role return. No equip/discard/save command was sent in the live run.
Canonical party/resources, inventory, money, leader, quest progress
and script globals stayed unchanged. All ten user saves, real user
configuration and exclusive fixture 96 stayed hash-identical; the
private configuration's hash and modification time also stayed fixed.
The clean engine log and screenshots remain in session artifacts;
the owned process, fixture, helper, config, discovery credentials and
temporary database extract were removed.

#### Equal-level New Equipment tie direction

The original equipment-creation path at `0x004c3e0a..0x004c3e46`
removes the oldest handle when the recent vector already contains six,
then appends the new instance at its end (`0x004c3e46` and
`0x004c3f12..0x004c3f99`). `0x00450d10..0x00450d76` copies this
vector forward, so the New builder visits oldest first, not in the
newest-first order exposed by the current generic inventory query.

Both compatible branches append. At `0x00450085` the underleveled
vector's end is frame slot `+0x50`; at `0x00450095` the eligible
vector's end is `+0x28`. Their constructors at
`0x0044ff21..0x0044ff2d` and `0x0044ff60..0x0044ff70` distinguish
the allocator byte, begin, end and capacity members; argument pushes
must be accounted for when reading these stack offsets. In contrast,
the incompatible branch `0x0045001b..0x0045002b` inserts at its
vector's **begin**, reversing acquisition order for those rows.

The compatible sort `0x00453660` uses insertion sort for at most 16
entries (`0x00453676..0x0045371c`). Only strict lower requirements
shift previous rows; equal levels retain their input order. Each New
partition has at most six handles, so compatible equal-level rows
remain **oldest first**, whether eligible or underleveled. Incompatible
rows remain **newest first**. This does not establish stable ties in
larger normal-category vectors, which enter another sorting path.

The read-only `equipment_item` lookup now preserves source positions
and reverses their tie key only for positive-limit New rows. It does
not reverse the whole New list or mutate generic/saved acquisition
history. Normal-category ordering, row grouping, counts, stock,
Property and persistence are unchanged. This certifies the current
distinct-definition New presentation, not separate duplicate-instance
rows, equipped prefixes or forged-instance modifiers; those still need
the full owned-instance model.

The new three-scale regression failed before the fix, then passed
conflicting ID/acquisition orders, two roles, eligible and underleveled
ties, newest-first incompatible rows, unchanged normal-category policy,
matching paint/preview/Enter/pointer targets and an actual Space equip
of the displayed oldest compatible row. Generic history and canonical
state stay exact during browsing. Four older tests still used raw
New recency for their UI expectations or assumed the newest head item
was row zero; they now use role-aware displayed identities or select
the intended Head category. The final **67-test menu suite passes**,
as do affected all-target check, binary build, formatting and
whitespace checks.

Owned original-asset PID 14759 at 2560x1782 loaded six distinct handles
oldest first: `3558/3604/3586/3572/3622/3635`. Tianhe's New rows are
`3558/3586/3622/3635/3572/3604`; Lingsha's are
`3604/3572/3635/3622/3586/3558`. Normal Head/Body/Feet name-mask
references identify all six rows, including the scrolled sixth row.
Cross-ordinal text matching allows fractional physical-pixel placement;
this is not an exact cross-row raster-parity claim. Reviewed name panels
and an Enter popup confirm the expected presentation. First-row Enter
and second-row pointer popups were captured and cancelled without
equipping or discarding. Category and role returns reproduce the exact
New row-area pixels.

Canonical party/resources, inventory, money, leader position, scene,
quest progress and the full observed script-global array stay unchanged.
All ten user saves, real/private configuration and exclusive fixture 96
remain hash-and-mtime identical. The initial PID 14629 attempt stopped
after a startup load-reply timeout; the accepted run waited for title
frames and observed the single pending load without replaying it.
Both engine logs are clean. Owned processes, fixture, helper, private
configuration and discovery credentials were removed; screenshots and
validation logs remain in session artifacts. Header/vertical geometry
and the other unfinished parity work remain open.

### Equipment accessory action destination

The actual popup Equip callback `0x0044f970` resolves the current role
and requested owned instance through `0x004c40c0`. Its call to
`0x004abd30` plays `wa13.wav`; it is not a slot-selection dialog.
At `0x0044f9d0` it calls `0x0042e5e0` on the role's equipment block
at `role+0x920`. After validating the returned position as 0..5,
`0x0044f9e4` writes the candidate's unique instance ID (`item+0x190`)
directly to `role+0x920+position*4`. Recalculation follows at
`0x0044f9eb..0x0044f9f7`, then the list and retained equipped details
are rebuilt through `0x0044fc40` and `0x0044fe70`. No additional
accessory choice intervenes between the helper and the instance write.

`0x0042e5e0` first finds an exact already-equipped instance ID. For a
backpack instance it falls through to `0x0042e540`: accessory position
4 when empty, otherwise 5 when empty, otherwise 4. In particular,
matching the definition of the item in position 5 does not make a
different backpack instance replace position 5. This establishes the
actual action policy independently of the comparison updater.

The existing `PlayerEquipment::script_slot`, validated
`equip_from_inventory` transaction and p7 `ItemActions::use` already
implement this automatic backpack destination and close the popup on
success. No production change or invented slot picker was needed.
The existing focused accessory-comparison and six-slot script-equipment
regressions both pass; no redundant regression was added for unchanged
behavior.

Owned original-asset acceptance with PID 92531 exercised the real
Equipment row and popup Equip button in all four occupancy states.
Fixtures used the original level-one `Role`/`UpgradeData` stats, eligible
accessories 3648 (speed +15) and 3651 (will +35), and distinct owned
instance IDs. Both empty chose position 4; only position 4 occupied chose
5; only position 5 occupied chose 4. With both full, a backpack 3651
replaced 3648 in position 4, leaving position 5's 3651 instance untouched:
instance IDs `[1,2]` became `[3,2]`, speed 51 became 36, and will 53
became 88. The replaced 3648 returned to the backpack and the popup
closed immediately. Canonical snapshots matched exactly except the
intended equipped instance/definition, backpack counts and derived stats
(excluding elapsed time and world/camera pose).

The final duplicate-definition result survived an actual save/load.
Money, resources, other roles, grants, script globals and recency remained
unchanged. All ten pre-existing saves stayed hash-identical; the owned
process, exclusively reserved slots 96/97, configuration, credentials
and temporary helper/database dumps were removed. Screenshots and clean
game log were retained in session artifacts. This closes the accessory
chooser uncertainty, not native equipment partition/order, complete
owned-instance inventory or forged-instance modifiers.

### Equipment portrait eligibility tint

The constructor loop `0x0044e8a3..0x0044e8d3` binds
`EquipmentWindow/ImgRole%d` for roles 0 through 3 to the pointer array
at window `+0xe0`. These are the owned layout's
`OiramLook/StaticImage` character portraits, not level labels or slot
icons. Their original `gy0` images are `tou1`, `tou2`, `tou4`, `tou3`
respectively. Each authored child rectangle is `(6,9,152,185)` inside
`touxiang` at `(12,333)`, yielding global `(18,342,152,185)`.

The detail updater's `0x004517f4..0x0045188f` branch checks the same
positive per-role minimum and current-level threshold as numeric
comparison. It calls CEGUI's four-corner
`StaticImage::setImageColours` (CEGUIBase RVA `0x0009d110`) on the
selected role portrait. All four corners receive opaque white for an
eligible or absent candidate. Incompatible or under-level gear receives
opaque RGB `(147,185,222)`: constructor float arguments
`0x3f139394`, `0x3f39b9ba`, `0x3f5ededf`, `0x3f800000`.
This is multiplicative image tint, not a translucent colored rectangle
or a swap to disabled artwork.

The p7 menu captures the original portrait sprites and paints only the
selected role after resolving the current detail item. It therefore
uses newly equipped retained details rather than the rebuilt row-0
preview, and responds to actual hover, role and category changes.
Equipment toolbar art remains above the deferred portrait.
`IUiHost::image_rect_tinted` preserves the usual atlas UVs, texture
resolution, logical-to-framebuffer DPI scaling and background draw list;
its alpha multiplies the enclosing style alpha. Ordinary `image_rect`
uses this same path with a white tint, preserving existing callers.

All 49 PAL4 menu tests and 14 UI-host smoke tests pass. The new
three-scale regression covers role-incompatible and under-level rows,
pointer versus stationary-keyboard browsing, retained equipped details
with an incompatible row-0 item, role/category and empty-list resets,
original geometry/UVs and full persistent-state equality except the
intended equip transaction. Real imgui draw-data checks verify tint,
UVs, 1x/2x DPI and composed/restored alpha inside and outside windows.
Both affected crates' all-target checks, the game binary build,
formatting and whitespace checks pass.

Original-asset acceptance with owned PID 82412 at 2560x1782 verified
level-14 Tianhe's eligible 3504, under-level 3506 and incompatible 3526
portraits. The two ineligible crops match exactly; 114482 pixels change
from the eligible crop, including 58969 matching the native RGB
multiplication within two channel levels. Level-1 Lingsha's valid 3526
portrait remains pixel-identical after actually equipping it, despite the
rebuilt preview showing incompatible sword 3504. Actual hover restores
the tint; role change and an empty category restore white. Full tracked
player, inventory, money, recency, instance-counter, menu-grant and script
global snapshots match except the intended 3526 instance/stat transfer.
The game log is clean. Every pre-existing save remains hash-identical;
the owned process, exclusive fixture/result saves, credentials,
configuration and temporary helpers were removed. Screenshots and log
are retained.

### Persisted Property used-item prefixes

The original Property builder `0x004710f0` treats ordinary categories
0 through 4 differently from New (native category 5, p7 category -1).
At `0x0047119d`, getter `0x004c6c70` resolves the category's saved
bag-record handle through `0x004c6b10`. A live cached record is inserted
first; `0x004713ce..0x004713d2` skips that same record in the remaining
category iteration. This is a used-item prefix, not pointer selection,
last acquisition or ordinary ascending definition-ID order.

Setter `0x004c6c60` writes the category's reference at manager
`+0x58+category*4`. Ordinary target-use callback
`0x00472930..0x00472a2a` first applies the effect and removes one item,
then stores the remaining record's handle or zero before rebuilding.
Browsing, acquisition and Discard do not select a new cached reference.
The portable-save hide callback `0x00472c50` similarly stores remaining
3182 or zero only when SaveWindow actually hides, not when it opens,
refreshes after saving, or cancels an overwrite confirmation.
The EarthBall special-use branch `0x00472895` also writes `3067` into
the category's `property_use_cache` without consuming the item before
invoking `0x004735c0` (`WA43.wav` + active scene `EarthBall()`).

These are persistent references: native save
`0x004c7107..0x004c712c` writes five four-byte cache values interleaved
with the category bags, and load `0x004c72e2..0x004c7307` reads them.
Constructor `0x004c66f0` starts record handles at 1; reset
`0x004c6823` clears cache entries to zero. A cache holds the bag-record
identifier at record `+4`, not its definition ID: lookup
`0x004c6ce0` compares those identifiers, while first acquisition
`0x004c68f7..0x004c6928` allocates a fresh monotonically increasing
handle. Removing a stack and reacquiring the same definition must not
revive its old prefix.

The current grouped-property model persists five normalized definition
references in `property_use_cache`, invalidating matches whenever either
inventory removal path exhausts a stack. This reproduces the cached
record's lifetime without adding property-instance identity to unrelated
systems. Category-aware menu use atomically updates the successful
ordinary-use prefix; existing categoryless use retains New semantics.
The popup/selector captures its opening category, rather than inferring
one from the item definition. Portable use retains category context
transiently and publishes the remaining-item prefix on actual hide;
save/load and state restoration discard pending context.
Read-only list construction moves a valid cache match to the front
without duplicating it or altering quantity, recency or selection state.

All 51 PAL4 menu tests and 12 PAL4-enabled session tests pass. New scaled
coverage verifies target-confirm-only updates, one promoted row, unchanged
New order, rejected-use guards, serialized restoration, exhaustion,
Discard/reacquisition non-aliasing and hide-only portable behavior.
Session coverage includes a busy/failed save and restoration before hide.
Existing detail/cursor tests now expect the actual used-item prefix,
including the cached portable item becoming row 0. The affected
all-target check, binary build, formatting and whitespace checks pass.

Original-asset acceptance with owned PID 84005 at 2560x1782 verified
item 3001 moving ahead of 3000 after actual target use, quantity 2 to 1,
and Tianhe HP 10 to 210. An actual owned-slot save/reload preserves that
prefix and its pixel-identical detail crop. Portable item 3182 consumes
one copy on opening while its category cache stays unset, then becomes
the auxiliary category's first row only on hide. Canonical snapshots
match exactly except the intended quantities, recovery and two cache
entries; all other players, equipment, resources, recency, counters,
money, grants and globals remain unchanged. The log is clean; every
pre-existing save remains hash-identical. Owned process, exclusive
fixture/result saves, credentials, configuration and temporary helper
were removed, retaining screenshots and logs.

At the end of the cached-prefix slice, base ordering remained separate.
Native category indexing `0x004c6c00` traverses the property vector from
the end; first acquisition appends a record and subsequent quantity
increases at `0x004c6980` do not move it. New has an independent
six-entry acquisition-recency vector. Replacing those ID-sorted
base rows therefore required a distinct persisted first-insertion order,
not reuse of the bounded acquisition history or of this use cache.
Equipment row partition/order also remains pending.

### Property category first-acquisition order

The original manager allocates a record only on a stack's first
acquisition: `0x004c68ef` skips allocation for an existing stack, while
`0x004c68f7..0x004c6928` allocates its handle and inserts at the category
vector's end. Existing-stack additions `0x004c6980..0x004c698f` update
only quantity, capped at 99. Getter `0x004c6c00`, specifically
`0x004c6c35..0x004c6c4e`, returns `count-1-index`, so ordinary category
base order is reverse first insertion, not ID order or last top-up.
Accessor `0x004c6c90` directly returns the category vector and does not
sort it. Exhaustion `0x004c6aa3..0x004c6af3` removes the record; a
subsequent acquisition allocates a fresh record at the end.

Save helper `0x004c7050` writes records from begin to end in 12-byte
steps (`0x004c708f..0x004c70a9`). Load helper `0x004c6e30` clears its
destination then reads and appends records in file order
(`0x004c6e9c`, `0x004c7028..0x004c703b`).
Thus this order is saved independently of both the six-entry New list
and the category's used-item cache.

The persistent state now stores full `property_acquisition_order`.
Only a zero-to-positive `add_property` creates a position; partial use,
top-up, saturation and zero-count grants do not move it. Both stack
deletion roots remove its position together with any cached reference,
including portable-save consumption through the generic count path.
Both roots also remove its New reference: leaving a dead portable stack
in the six-entry history would evict a live entry on the next grant,
incorrectly reducing the visible New list to five items.
The menu traverses this order backwards, filters the displayed
category, then prepends a live used-item cache exactly once.
New continues using acquisition recency; equipment retains its
existing ordering pending a separate native partition/instance slice.
The ordered vector is serialized without reconstructing history from
the bounded New list or rewriting any existing save files.

All 52 menu tests and 19 persistent-state tests pass. New three-scale
coverage uses nine material stacks acquired in a deliberately non-ID
sequence, retains history beyond New's six entries, and verifies that a
top-up changes New but not base order. Recorded rows, read-only canonical
guards, used-item prefix composition, JSON restoration and
Discard/reacquisition are covered. State coverage additionally exercises
99-item saturation, partial consumption, exhaustion, zero/invalid grants
and regranting a stack. The portable-cache test checks that last-copy
generic consumption removes the stored position and a later grant
preserves six live New entries and produces exactly one row after
reacquisition. Existing scroll and selector-exhaustion tests
now use the native reverse-insertion row identities instead of ID order.
The affected all-target check, binary build, formatting and whitespace
checks pass.

Original-asset acceptance with owned PID 85953 at 2560x1782 verified
category base rows `[3003,3000,3001]` against the separate New order
starting with 3000. Actual target use of row-2 item 3001 consumes one
copy and restores Tianhe HP from 10 to 210, producing cached rows
`[3001,3003,3000]` without changing acquisition order. An actual owned
save/reload preserves this ordering and pixel-identical description
text. Confirmed Discard of the remaining cached stack removes its
saved position and cached reference, restores base rows `[3003,3000]`,
and exactly restores the original first-row description crop.
Canonical transfers before use, after recovery and after Discard match
all tracked inventory/history/cache, player/equipment/resource, money,
counter, grant and global fields, apart from the intended mutations.
Startup load timeouts were observed without replaying the load.
The log is clean; every pre-existing save remains hash-identical.
The owned process, exclusive fixture/result slots, credentials,
configuration, bytecode cache and temporary helper were cleaned up;
screenshots and validation logs remain.

### Portable-save browser return lifecycle

The original SaveWindow constructor `0x0044c490` installs vtable
`0x00844790`; its show/hide method `0x0044c500` emits
`after_use_property` at `0x0044c59a..0x0044c5b4` on hide in adventure
mode 2. Attached-property callback `0x00472c50` checks attachment through
`0x004bae00` (the root's parent pointer, not a visibility flag), looks up
portable-save item 3182, updates the category's cached item reference or
clears it when exhausted, and calls `0x004710f0(category,false)`.
The active category is preserved, but the rebuild does not restore scroll
or selection: a nonempty list gets hover row 0 and scroll 0; an empty list
has no actionable row.

This event is tied to actual browser closure, not any save confirmation.
SaveWindow slot handler `0x0044cd60` asks for confirmation for both empty
and occupied slots, using original GameString 231 and 109 respectively.
Confirmation callback `0x0044d090` saves only for result 1, then refreshes
the browser through `0x0044cab0` without hiding it. Cancellation likewise
does not hide it. SaveWindow's key handler is `0x0044cec0`; the nearby
LoadWindow callbacks `0x0044bb60`/`0x0044bbe0` must not be used as save
completion evidence.

The session now tracks portable-save source context transiently, not in
saves. It rejects toolbar/menu navigation, non-Save system actions and
audio changes while that browser is active, and refuses closure while a
save is pending. Actual Escape or completed frame-close dismissal returns
to Property, clears the context and triggers the non-restoring rebuild.
The existing property category and fractional browsing position remain
untouched while the browser is open. Loading resets the context; ordinary
System entry still closes normally instead of returning to inventory.
Portable empty slots now require confirmation too, without changing
ordinary System's pre-existing empty-slot behavior.

The presenter reuses the existing save-browser composition, hides the
System sidebar controls and their separate `kuang` background, and keeps
Property selected on the toolbar. Original `SystemSetting.xml` places the
four button pictures in `duihuakuang0:xitonganniu` on that background;
hiding only the button subtrees leaves their pictures visible. Portable
confirmation wording follows GameString 231/109; their color runs are now
preserved by the confirmation presentation slice below. Full standalone
SaveWindow composition, general FormatEditbox behavior, and property
cached-item row ordering remain separate parity work. In particular,
row 0 here means the first row in the existing inventory representation,
not a newly certified native ordering or cached-item partition.

All 45 menu/UI tests and 11 session tests pass. The new scaled
1x/1.5x/2x cases cover a last-copy empty support category and a long
support list at fractional scroll 206.55, category retention while open,
empty/occupied confirmation cancellation, completed frame-close and
Escape return, row-0 keyboard retargeting, pointer-marker clearing,
sidebar background visibility, canonical navigation/audio guards and
full persistent-state equality after the one intended consumption.
Session tests additionally cover pending-save closure protection,
successful/failed completion remaining in the browser, and stale
context removal on state restoration. Affected shared/yaobow all-target
checks, binary build, formatting and whitespace checks pass.

Authenticated 2560x1782 live acceptance used owned PIDs 66401 and 68199
with original assets, original support-item definitions and original
level/gear-derived resource caps. It verified scrolled native popup use,
one-copy consumption, blocked toolbar/sidebar input, cancelled overwrite
confirmation, an explicit successful UI save to exclusively owned slot
96, result acknowledgement remaining in the browser, same-category
row-0 return, reload while the portable browser was open, ordinary
System closure afterward, and last-stock empty-category safety through
both Escape and completed frame-close input. The final rebuilt binary
also verifies that the baked sidebar pictures disappear in portable
mode and remain visible in ordinary System mode. Exact saved inventory,
every player's gear/resources, recency, instance counter, grants/globals
and money 6754 match the intended consumption. No UI panic/runtime-error
records were observed. Both owned processes and hash-verified fixture/
result saves, configuration, helper and discovery credentials were
removed; every pre-existing save is unchanged and screenshots/logs remain.

### Portable-save confirmation highlighting

Original GameString 231 highlights `储存进度`, while GameString 109
highlights `覆盖这个进度`, between white `确定要` and `吗？` runs.
Both use `<colour red=255 green=187 blue=0 alpha=255>` and reset the
suffix color with `<dc0>`. The portable save presenter now reuses the
existing clipped native-font confirmation renderer to preserve those
white/amber/white runs instead of stripping the message to a single
white string. The short original messages fit the current message area;
this is not a claim about unresolved FormatEditbox punctuation or
word-breaking behavior. Ordinary System confirmations and all save/
cancel callbacks are unchanged.

All 46 menu/UI tests pass. The new 1x/1.5x/2x regression verifies both
empty-slot and overwrite prompts, contiguous native-font positions,
exact RGB/alpha values, cancellation remaining in the browser,
Space/Enter not implicitly confirming the modal, unchanged canonical
state after the entry consumption, no new empty-slot file, and byte-for-
byte equality of the occupied private test save. Affected yaobow
all-target checks, binary build, formatting and whitespace checks pass.

Authenticated original-asset live acceptance with owned PID 69975 at
2560x1782 verified the occupied-slot prompt against exclusively owned
slot 96. Its text-area screenshot contains both amber action glyphs and
white surrounding glyphs (444 amber / 153 white pixels under the
recorded pixel predicates), and visual inspection confirms the
highlighted phrase. Space/Enter do not submit the confirmation; No keeps
the browser open, and subsequent Escape returns to Property. Exact
saved players/resources/gear, inventory, recency, grants/globals,
instance counter and money match only the one intended entry
consumption. The occupied fixture and every pre-existing save remain
hash-identical. Empty-slot wording/color is covered by the isolated
recorded-host test, not a live action against an unreserved user slot.
Initial load/state requests exceeded the five-second reply timeout;
read-only observation resumed without replaying the load. No UI panic/
runtime-error records were observed. The owned process, exclusive
fixture/result saves, private configuration, helper and discovery
credentials were removed after hash verification; screenshots/log remain.

### Standalone portable-save composition

Portable saving now uses a separate native layout rather than the System
browser. The
owned `layouts\savewindow.xml` is 24302 bytes and differs from
`SystemSetting.xml`. SaveWindow initialization `0x0044c600` binds
`BtnLoad0..9`, `BtnClose` and `List`. The asset's root is 800x600;
`SaveWindow0` is `(79,45,640,520)`, its List is globally
`(79,81,636,393)`, and its title uses `zi0:chucunjindu2`.
Page controls start at `(82,499,64,51)`; their X offsets are authored
individually, not a uniform 63-pixel grid. The native close control is
`(754,554,40,40)`. Full-screen `kuang0:dise` and `gy0:youxiaanniub`
are part of this layout, rather than substitutes from SystemSetting.

Page refresh `0x0044cab0` reparents `ImgSelectMask` to the active
`BtnLoad` through `0x0044cb23..0x0044cb2a`, disables parent clipping,
and sets absolute X/Y offsets to -30/-25 through IAT `0x00842160`
and `0x00842164`, resolved against owned CEGUIBase exports
`Window::setXPosition` / `Window::setYPosition`. It copies the selected
button text into the marker's StaticMask. The presenter now captures
the original `jingquedianji0:huali` marker before the shared SaveRows
installer makes its capture window transparent, and paints it at those
verified offsets, without carrying over System's selected-button art.
The general native-layout renderer already preserves AlwaysOnTop order.

The original backdrop is translucent, not an opaque replacement screen.
Owned `imagesets\kuang_0.imageset` maps `kuang0:dise` to the 16x16
rectangle `(488,315)` in `kuang0.png` (atlas MD5
`7310f3ebc8df2a3a3c434647f7eb32a3`). Decoding the complete atlas through
the repository CPK reader verifies that every pixel in that rectangle
is RGBA `(32,75,125,153)`.

The `show_save_ui` subscriber registered at `0x0044c44c` uses functor
vtable `0x0084448c`; invocation `0x004455e0` forwards to `0x004a9aa0`.
Its show path looks up/creates the named SaveWindow and calls its
show/hide vcall, without hiding sibling windows. Base `0x004bad80`
attaches the root to its parent, removing an old parent if necessary.
Its initial IAT `0x00842220` call is CEGUI String's
`build_utf8_buff`, not a window visibility operation. Together with
Property's retained attachment and the single subscriber, this
establishes the Property underlay rather than merely inferring it
from an attached root.

The portable-use helper `0x00473280(false)` at
`0x004733bb..0x00473409` removes three handles through the manager at
`+0x19c`, clears Property's `+0x78/+0x7c/+0x80` handles and releases
its `+0x84` object. The matching creation path references
`ui\model\` / `_ui_flower`, not a Property window hide.
Property rebuild `0x004710f0` formats quantity cells through `%d`
at `0x004712ad`, `0x004714d2` and `0x0047174e`; they do not
automatically become live inventory queries during the save overlay.
The presenter therefore retains the visible pre-use row IDs,
quantities, list count and detail item (including offscreen keyboard
focus), paints Property and its toolbar read-only
under the translucent native SaveWindow, and omits the 3D preview.
It does not clamp away an exhausted source row or expose System
actions. The existing actual-hide return remains the point at which
the same category is rebuilt from current inventory.

All 46 menu/UI regressions, affected all-target checks, binary build,
formatting and whitespace checks pass. Expanded 1x/1.5x/2x tests
verify native list bounds, page-marker image/offset, authored page
button hit areas over a blocked Property toolbar, the pre-use quantity
and offscreen detail even after last-stock consumption, modal capture of native close,
same-category return and exact canonical/file invariants. Parallel
private-save fixtures use an atomic suffix in addition to PID/time
to prevent namespace collisions.

Authenticated original-asset live acceptance with owned PID 73193
at 2560x1782 verified the standalone title/frame, translucent Property
underlay, native page marker, last-page navigation and selected slot
96. Space/Enter and native close did not submit the highlighted
overwrite prompt; explicit No retained the browser and exact state.
Explicit confirmation overwrote only exclusively owned slot 96,
retained the browser, and left players/resources/gear, inventory,
recency, instance counter, grants/globals and money unchanged after
the one-copy entry cost. After feedback dismissal, native close
returned to Property; a second entry consumed the last copy, and its
close safely rebuilt Property. Ordinary System retained its distinct
sidebar/layout and closed the menu normally. Initial load exceeded
the reply timeout but was not replayed. No UI panic/runtime errors
were logged. The owned process, exclusive fixture/result saves,
configuration and discovery credentials were removed after verifying
every pre-existing save hash; screenshots/log remain.

This completes the standalone-window composition slice, not all menu
geometry: shared list/header/row metrics, ordinary System typography
and FormatEditbox punctuation/word-breaking remain general menu-detail work.

#### Portable-save page-label geometry

The original `fonts\system.font` specifies auto-scaled SimSun at 13 px
and native 800x600. SaveWindow's `BtnLoad0..9` use that font and opaque
black Normal/Hover/Pushed/DisabledTextColour; selected `StaticMask`
also specifies black TextColours. Its text is copied from the selected
button by native `0x0044cab0`, rather than centered like the button.

The owned OiramLook DLL's `OLButton::drawNormal` at RVA `0x17120`
centers vertically using `Font::getLineSpacing` (`font+0xd0`) and
pixel alignment, then calls `Font::drawText` with formatting 2.
The inherited PushButton constructor at CEGUIBase RVA `0x87020`
initializes its additional horizontal bias (`+0x75c`) to zero.
CEGUIBase `Font::drawText` at RVA `0xb3c60` dispatches formatting 2
to `0xb3ea7`: it pixel-aligns the rectangle edges and centers the
measured advance between them, then pixel-aligns the resulting X.
The exported PixelAlignOffset is 0.5; alignment uses integer
truncation after adding it, not banker rounding.

The selected marker is different. OiramLook's StaticText inherits
CEGUIBase `getTextRenderArea` (RVA `0xa0140`); Static's constructor
disables the frame and zeroes its insets. StaticText's constructor
(`0x9f9b0`) defaults horizontal formatting to 0 (left), vertical
formatting to 2 (center). Its cache builder (`0x9fca0`) centers the
formatted line height inside the authored area. SaveWindow's
`StaticMask` is `(38,43,42,17)` within the marker, therefore
`(8,18,42,17)` relative to the selected button after reparenting.
At 1x, the installed system-font line spacing of 14.828125 gives a
one-pixel vertical offset inside that 17-pixel area.

The presenter now reads authored button text and both text colors,
measures native system-font advances/line height, centers unselected
button labels, and positions/clips the selected label using the
authored StaticMask rectangle. `IUiHost::pixel_aligned_native`
performs the original rounding in framebuffer pixels, including
HiDPI conversion; logical-pixel rounding would be wrong on Retina.
This helper is necessary because the current p7 runtime has neither
a float-to-int cast nor the documented but unimplemented checked
conversion builtin. Ordinary System was unchanged in that slice; its page
controls are covered separately below.

The existing three-scale portable lifecycle regression checks first
and last page label positions, selection handoff, black color,
font index, clipping, and unchanged canonical state. The recorder's
synthetic 13-pixel line spacing is measured through the same API;
it is not substituted for the actual font's 14.828125. The real
imgui host regression checks 1x/2x framebuffer alignment, including
half-pixel ties and the original negative-coordinate truncation.

All 46 PAL4 menu tests and 13 UI-host smoke tests passed, followed by
the affected all-target check, binary build, formatting and whitespace
checks. Authenticated original-asset acceptance with owned PID 77763
at 2560x1782 verified first/last page labels and selection, then native
close returning to Property. Only the single entry item was consumed;
party/resources, remaining inventory and money stayed unchanged while
browsing and closing. No save command or confirmation was issued, no
panic/runtime errors were logged, and every pre-existing save plus
the exclusively owned fixture remained hash-identical. The owned
process, fixture, config, discovery credentials, helper and sampling
dump were removed; screenshots/log remain.

#### Ordinary System page labels and selection marker

The original `SystemSetting.xml` uses the same opaque-black, 13-pixel
system-font page buttons, but its selected label has an explicit native
format override. Constructor `0x0047e1a3` binds `ImgDataMask` at `self+0xb0`,
sets AlwaysOnTop and disables it. It binds `StaticDataMask` at `self+0x6c`;
`0x0047e1fe..0x0047e204` calls `StaticText::setHorizontalFormatting(2)`.
That is centered formatting, unlike portable SaveWindow's default
left-aligned StaticMask. Both labels retain vertical centering.

The native page callback `0x0047fd15..0x0047fd8c` removes the marker from
its old parent, adds it to the selected `BtnData`, disables parent
clipping, positions it at `(-30,-25)`, and copies the button's text into
StaticDataMask. The authored marker is 119x88 and the child label is
`(38,43,42,17)` within it: `(8,18,42,17)` relative to the selected button.
The ten 64x51 buttons start at native X
`45,109,171,234,297,360,423,486,550,614`, all at Y456. Their initial
SelectedState is false; the moving marker, not a persistently pushed
button image, indicates the chosen page.

The presenter now captures System's huali marker before SaveRows changes
its template image, draws it at the verified offset, and shares the
measured/pixel-aligned page-label renderer with portable saves. Ordinary
selected labels center in StaticDataMask; portable selected labels stay
left-aligned. Unselected labels center in their authored button rectangles.
Both use authored text/colors, native font advances and line height, and
the appropriate clipping rectangles. Page navigation and save/load
confirmation behavior are unchanged. This closes page-control typography,
not every remaining ordinary System text/layout discrepancy.

The new three-scale regression checks all ten labels with first/last
selection in Save and Load, marker handoff, font/color/clipping, settings
hiding the page controls, and unchanged canonical state. The first full
run caught a p7 conditional/concatenation precedence mistake that omitted
the portable button suffix; separating prefix selection from concatenation
fixed it. All 53 menu tests then passed, including portable lifecycle and
destructive-action guards, together with the affected all-target check,
binary build, formatting and whitespace checks.

Authenticated original-asset acceptance with owned PID88814 at 2560x1782
verified first/last Save and Load pages, settings handoff, returning to
Load, and closing normally. The initial fixture load exceeded its reply
timeout and was observed to completion without replay. System was entered
through its native toolbar hit area; numeric shortcuts only cover the
first three tabs. Party/resources, inventory and money stayed unchanged.
No save command or confirmation was issued, no panic/runtime errors were
logged, and all ten pre-existing saves plus the exclusive fixture remained
hash-identical. The owned process, fixture, configuration, discovery
credentials and helper were removed; screenshots/log remain.

### Metadata pickups, chest settlement and reward notices

The original GOB survey finds 484 tag-7 `GET_ITEM` objects, all with empty
research callbacks. Ordinary pickups therefore dispatch from their PropID,
EquipID and num metadata, not a fabricated script function. Native handler
`0x0059da60` prefers a positive property ID over equipment, adds the requested
property count (capped at 99), and creates one equipment instance. Its notice
still displays the authored count. Invalid definitions and full stacks reach
the same research-count settlement at `0x00599af0`; overflow is not a retry.
The fixed `object-store` property, not the guessed second GOB flag, controls
persistence. Positive research counts decrement, while negative counts remain
unlimited; auto-disappearing exhausted objects are hidden and disabled.

The survey also finds 133 metadata reward machines (OM07--OM10 chests and OQ20
money pickups). Their task sequences contain animation (3), property (7),
equipment (8) and money (9) tasks, with no item prerequisites. The implementation
handles these nonrepeating, manually activated reward-only sequences without
enabling unrelated mechanisms. Native `0x005a1400` consumes research count when
starting; `0x00594930` grants each reward and `0x00594b80` waits for the hint to
close before proceeding. Opening animation holds its last pose. A stored
scene/gameplay-block/object cursor is saved alongside inventory, so loading
during opening resumes the remaining tasks rather than awarding earlier ones
again. Completed opening poses restore without replaying reward sounds.
Store-zero objects reset on scene reconstruction.

Native animation-task start `0x00592510` plays `WC003.wav` for objects whose
fixed `object-marker` is 4. The sound starts with the opening task, not a guessed
AMF event; the bundled chest ANMs have no matching event files. Resuming an
interrupted opening replays that task's sound, while restoring a completed pose
does not.

The singleton hint at `0x004bf4a0` replaces the previous text and resets its
one-second timer (`0x004ab840`), rather than stacking a guessed toast queue.
The presenter reuses `hintWindow.xml`, its original nine-slice atlas cells,
13-pixel text, pale-yellow default and inline orange item-name markup, centered
at normalized `(0.5, 0.15)`. Notices are transient and cannot contaminate a
clean save thumbnail. Script notification booleans now control feedback without
preventing inventory mutation; signed counts retain each callback's native
acquisition/removal template and display requested rather than accepted amounts.
GameString IDs 251/252 cover properties, 251/126 equipment, and 194/267 money.
WA06/WA07 are acquisition/loss sounds. Native AddMoney plays WA40 even when its
notice flag is false; PayMoney has no reward sound. Money follows the clamp
at `0x004c5870`: zero through 9,999,999.

**Direct scene-script rewards and paid rest.** A static CALLSYS census covered
the 37 loose retail `.csb` modules under
`gamedata/script`, including their load/unload functions. It found 66 property
grants, 43 property removals, 11 equipment grants, 3 equipment removals, 18
direct character equips, 14 prescription grants, 4 money grants and 9 payments.
These are bytecode sites, not executed routes, and use registered OpenPAL4
handlers. For example, Q02 `func5003` checks for five of property 3020, removes
five and grants 30 each of 3012 and 3018; Q05 `Buiness_Q05_5002` grants 200 money.
The census does not cover effects behind indirect system calls, combat awards,
or alternate retail script distributions.

The 29 `giCheckPackProperty` sites use positive literal quantities. Native
`0x005d6050` requires an existing bag record and enough of the stack; the port
matches those authored checks but would also accept a missing stack at a
zero or negative threshold. M10's five `giGetPropertyNumb` calls query
properties 3253 and 3126; native `0x005d6c00` returns the stack count or zero.
No missing direct inventory grant was established.

Q03 `func5008` checks the inn result, the subsequent confirmation and the
150-money threshold before charging and calling `giPlayerTakeARest`. Native
`0x005d6fd0` applies the same active-member HP/MP writes as `giSetFullHP` and
`giSetFullMP`, then plays `WJ063.wav`; it does not debit money or refill rage.
OpenPAL4 now performs that settlement at the rest call instead of waiting for
the later script stat write. The inn presentation is still separate:
`giGetInnDialogResult` returns a constant in the port, but native `0x005d6fc0`
reads the inn window's result via `0x004bf480`. This change does not replace
that gate or alter the authored payment and confirmation branches.

Native hint sizing at `0x00549b30` measures the text and retains the original
frame-to-text size difference. The text receives 7 extra pixels horizontally
and 1 vertically; combined with the layout's 32/28 frame padding, the result is
measured text width plus 39 and height plus 29, matching the presenter. Exact
native `systemBold` sizing is now reproduced for reward notices.

`SystemBold.font` selects the shipped `SystemBold.ttf` at size 13; it is
FZXiaoBiaoSong-B05, not the Kai dialogue face or the bundled editor font.
CEGUIBase `0x100b6f10` calls the pixel-size routine at `0x10104510`, and glyph
advances are integer pixels (`0x100b4ac1`). The font's em is 256 units with
ascender/descender 231/-74. A 13-pixel em therefore corresponds to imgui's
15.48828125-pixel vertical span, not a normalized 13-pixel imgui font. The
native baseline is 11.73046875 design pixels; the presenter preserves its
fractional offset instead of adding the regular game-font offset or weight.
The dedicated face is loaded through the VFS, including packed installations,
registered between frames, and used for both measurement and drawing. Atlas
glyph advances are rounded at design resolution before canvas scaling.

The original-font regression matches 52-pixel "宝箱已锁", 78-pixel
"矿石不可挖取", and 33-pixel `A0 x3` widths, including 1.6x/2x scaling,
and the first glyph's native 0.73046875-pixel top offset. This verifies
metrics, not pixel-identical antialiasing: the renderer still uses stb instead
of the original FreeType rasterizer. Dialogue fonts remain unchanged; the native
menu typography pass above adds the separate SimSun face.
Live M13 `item201` wrong-leader interaction renders the native bold rejection
notice through the packed font resource, leaves inventory unchanged, and expires
normally. The original-font regression, 58 PAL4 tests, release build, affected
all-target checks and workspace formatting pass. Owned slot 96 and the test
process are removed.

Actor-specific pickups now use the native dispatcher gate at `0x00425950`.
`validfor=1` requires Han Lingsha and rejects with GameString 265 ("宝箱已锁");
`validfor=3` requires Murong Ziying and rejects with 266 ("矿石不可挖取").
Both failures display the singleton hint and play WA05 without claiming the
object or advancing its tasks. Other values do not impose a leader gate.
Native leader assignment at `0x004238b0` maps Player-TIANHE/LINSHA/MENGLI/ZIYING
to 0/1/2/3. Physical and named agent interaction share the eligibility check;
the latter reports 409 for a mismatched leader.

Physical XZ selection accepts the authored radius boundary, as native
`0x00599990` does. It uses the engine's lookup-based distance for both
radius admission and ranking: `0x006677a0` rounds the sum of squares to
binary32, then `0x006672a0` indexes the square-root table initialized by
`0x00667200`. At X offset 36 and Z offset `0x42400100` (binary32),
retail reports exactly 60 and admits a radius-60 GOB even though an
exact square root puts it outside. At Z offset `0x42401000` it reports
`0x42700cc9` and rejects it. For height selection, `0x004253cf` calls nearest
object dispatcher `0x005a6610` with the leader position and tolerance returned
by `0x00443790` (twice the player object's float at offset 0xdc). Height-limited
objects require strict bounds around the player's Y; height-limit zero bypasses
that check. The bounds are compared before rounding the sums back to binary32
(`0x00599a01`–`0x00599a29`). With player Y 2048, the native predicate
rejects object Y 1969 and 2127 at tolerance 79, and admits both at
tolerance 79.000030517578125. Physical selection and switch admission
share the wider check. Native `0x00666cf0`/`0x00666f10` derive the
tolerance by merging the actor DFF's atomic bounding spheres in
clump-local coordinates, cancelling the
root world transform. DFF loading at `0x006b6ed7` prepends atomics; traversal at
`0x006b6020` therefore reverses serialized order. This matters because sphere
merging is order-dependent. The actor loader now computes and caches the same
diameter during its existing parse, rather than guessing a height constant.
Invalid sphere data is ignored and coincident centers avoid division by zero.

Ordinary scripted examine callbacks use the same live GOB origin, authored
radius, and height check as other GOB interactions. A later candidate
replaces the first only if it is strictly closer, as at native
`0x005a6703`–`0x005a6718`. The nearest search walks the same GOB tree as
the world update, so ties between GOBs favor the first case-sensitive
name in raw byte order, not the first object loaded into the scene.
A two-node native probe with only eligibility and distance callbacks
substituted selected node one at distances `(40, 40)` and `(39, 40)`,
and node two at `(40, 39)`. In M10/1, the 60-unit radii of `mario001`
(`func7006`) and `mario002` (`func7005`) overlap; the selected callback changes
across the midpoint. At `(187.1315, 17.731007, -1002.5602)` with height
tolerance 30, the retail distance/height predicate accepts both and returns
37.929203 and 37.476669 respectively, so `mario002` wins. The regression
loads both shipped meshes and shows the old XZ mesh-bound selector instead
picks `mario001` at that same stance. Q01/Q01Y's `func1012` and
`func1013` ladder handlers retain their existing mesh-extent admission so
the approach at the other end of the climb does not depend on anchor distance.
Live F input selected `func7005` in the M10 overlap and still started
Q01's `func1013` at its authored endpoint `(756, -378, 951)`, outside
the second ladder's 60-unit anchor radius.

Physical NPC talk has its own probe before the GOB search. The keyboard
dispatcher (`0x004251b3`–`0x00425229`) tries the nearest eligible NPC before
the GOB paths (`0x004252e9` onward). The NPC record reader (`0x00523073`–
`0x00523095`) loads visibility, talk-enable and radius fields in that order.
The proximity scan (`0x0043c739`–`0x0043c7ac`) requires a visible, talk-enabled
NPC and measures lookup-based **3D** distance from the live actor origin.
The authored radius is inclusive; only a strictly closer candidate replaces
the current choice. Native replay with the M10/1 `MN001` radius of 100
admitted distances 75 and 100, rejected 101 along either the horizontal or
vertical axis, and rejected hidden or talk-disabled actors at distance 10.
OpenPAL4 no longer uses the old 50-unit XZ probe for NPCs. Named agent
dispatch, ordinary GOB ranking and the Q01 ladder mesh probes are unchanged.

Validation: 58 PAL4 library tests pass with original assets enabled, including
metadata parsing, signed/silent/capped grants, equipment instance counts,
physical selection and transient feedback reset. The release build, affected
all-target checks and workspace format check pass. Live Q01 checks exercise
F-key pickup, repeat rejection, native hint rendering and reward sound lookup,
complete chest grants, settled save/load, and saves at task cursor 0 and 3.
Loading cursor 3 grants only the remaining three portable-save items, without
duplicating the two equipment instances. Test slots 96--98 are removed;
existing slots 1--5 are not overwritten.

The leader-gate follow-up passes nine focused reward tests, including traversal
of the mounted original corpus (104 actor-specific pickup entries), rejection
without settlement, valid leader grants and inclusive XZ-boundary selection.
A live M13/1 `item201` check rejects Tianhe through both agent and F-key input,
allows Ziying to collect through F, rejects repeats, and preserves the claim
after save/load. Temporary slots 96--97 are removed. Release build, affected
all-target checks and workspace formatting pass.

The height/opening follow-up adds synthetic sphere tests for nested rotated
frames, cancelled root translation/scale, contained and coincident spheres,
invalid radii, and reverse traversal. Physical tests reject exact upper/lower
Y boundaries and accept the height-limit-zero bypass. Live Q01 `item008`
rejects F-key pickup at Y offsets +/-79 and accepts +78 using Tianhe's computed
78.49662 diameter; failed attempts leave no claim. The collected claim survives
save/load without duplication. Q01 `item101` still settles its complete chest
rewards, resumes an opening save at cursor 0 with identical inventory, and
rejects repeats after settled save/load. Temporary slots 96--97 and owned test
processes are removed; existing slots 1--5 remain untouched.

## World mechanisms: first verified slice

`pal4_gob_inspect --root <PAL4-root> --mechanisms` exports machine and floating
GOB metadata as JSON without enabling any gameplay behavior. The original
corpus contains 588 entries across 362 discovered scene/block pairs. It includes
linked activators, moving-platform callbacks, camera tasks and compound task
lists; these are not interchangeable with PAL3 mechanisms.

M17/4's `rotate1`, `rotate2` and `rotate3` now automatically rotate their
authored models, at -10, +10 and -10 degrees/second respectively. The narrow
runtime accepts only unlimited, repeating, auto-touch, non-stored machines with
a single task 18, positive expected duration, wait mode 1, zero wait time, no
effect/sound and no item conditions or research callback. Pitch/roll must be zero;
this avoids pretending local-axis rotation implements arbitrary native Euler
updates. Compound tasks remain unsupported rather than partially executing.

Read-only native evidence from the local unpacked PAL4 executable:

- `0x005a182b` stores auto-touch at machine offset `0x284`.
  `0x005a1990` clears task groups and auto-starts enabled auto-touch machines.
- `0x005a0848` reads `PAL4_GOMTask_even_rotate_speedY`; `0x00594340` applies
  `speedY * delta_seconds` through relative rotation (object vtable slot 8).
- `0x00665990` adds the relative Euler values and wraps at 360 degrees.
  The selected original props have only authored yaw, so rotation preserves
  their placement instead of orbiting the world origin.
- `0x0059f000` ticks the task groups and restarts repeat-enabled machines
  without restoring their authored transform. The supported endless, silent
  rotation therefore needs no independent persistent task cursor.

Rotation uses the existing director simulation gate, not wall-clock time:
agent pause and player menus stop it; normal script execution does not.
Disabled objects stop advancing. `giGOBReset` restores the existing full
authored-transform snapshot, and subsequent ticks rotate from that snapshot.
No save format or existing script-driven reconstruction is changed.

Validation: 59 PAL4 tests pass with original assets, including all three M17/4
metadata records, signed speed, equivalent one-second/split-frame updates,
authored yaw/translation preservation, disabled-object pause, reset, invalid
delta rejection and stored-machine exclusion. Affected all-target checks and
the release binary build pass. Linked doors/switches, moving platforms/riding,
collision changes, hazards and compound task settlement remain open; this
milestone does not claim full world-mechanism or live-rendering parity.

### Script-triggered movement

`giGOMTouch(name)` now starts supported native machine task programs rather
than discarding the call. This slice accepts exactly `(16, 0)`: establish
the authored task start position/Euler rotation, then translate linearly to
the absolute target over `PAL4_GOMTask_expt_time`. Both tasks require wait
mode 1 and zero wait time; the machine must be manual, non-repeating,
non-floating, without inventory/leader conditions, disappearance or collision
requirements. Effects must be empty; supported movement sounds are described
below. Later verified rollback and floating subsets are described below;
other compound programs remain gated as whole programs.

The silent examples are M07/6 `dy` (five seconds, Y 240.4442 to
349.4442) and M07/7 `ladder` (three seconds, Y 213.5731 to 96.5731).
Original M07 `func7004` calls `giGOMTouch("dy")`; `func1023` calls
`giGOMTouch("ladder")`. These calls start motion without blocking the script;
the original functions manage their own waits/camera choreography.

Read-only native evidence:

- `0x005d3ea0` implements `giGOMTouch`: resolve the named object and invoke
  its activation vtable slot `0x50`. Machine activation at `0x005a1400`
  rejects exhausted/running objects and decrements positive research counts.
- `0x005a0443` constructs task 16. `0x005981c0` applies absolute position
  and rotation, and its start values also become the machine reset snapshot.
- `0x00595120` records task 0's start position. `0x00595300` clamps elapsed
  time at the authored duration, interpolates each coordinate at
  `elapsed/duration`, and sets absolute position. `0x00661bf0` with mode 0
  is linear interpolation, not easing or speed-based movement.

Movement preserves authored scale and Euler placement; subsequent frames
change only translation, preserving concurrent script rotation/scale edits.
Repeated touches while running do not restart it. Disabled objects and
simulation pause stop the clock. Reset cancels the active movement before
restoring the task's start matrix, so a later tick cannot undo the reset.

Stored motion progress lives in the save's `object_motions` map, keyed by
lowercased scene/data-block/object, separately from pickup/chest claims.
Elapsed time and remaining research count are restored; an interrupted
move continues from its saved point, and a completed move restores its
target pose. Non-stored motion remains scene-local. This does not serialize
or resume arbitrary AngelScript cutscenes.

The initial silent slice passed 62 PAL4 tests with original assets, including linear
interpolation, active/finished reactivation rules, disabled/invalid-delta
handling, later script rotation, stored progress round-trip, both original
M07 programs, reset cancellation and sounded/floating-program exclusion.
Affected all-target checks, release build and formatting pass.
Live M07/6 `NO006_key` interaction executes the original `func7004` and
`giGOMTouch` (verified in VM trace), moves `dy`, and freezes under agent pause.
A save at elapsed 0.6 restores Y 253.5242; another second reaches Y 275.3242.
It finishes exactly at Y 349.4442, which survives a settled save/load.

### Movement sounds and task ownership

The same complete `(16, 0)` program now accepts a nonempty movement sound
only when `PAL4_GOMTask_move_sound_time` is `-1`. This covers the surveyed
M07 `wc001` and M08 `WJ069` doors. Finite sound counts, effects, collision,
conditions, repeat/auto-touch and floating/riding programs remain excluded.

Read-only native evidence:

- Task start `0x0059525f` passes the authored sound count to `0x0062fcf0`.
  The sound-manager update at `0x00630e94` handles `-1` separately, restarting
  finished playback without decrementing the count. Finite counts instead
  decrement at `0x006310fb`.
- Task destruction at `0x00595010` explicitly stops its sound handle.
  Completed task groups call `0x005ec190`, which destroys their tasks;
  the sound does not outlive a completed movement.
- `0x00599653` stores the fixed `clip` property at object offset `0x1a8`.
  This flag is passed to sound startup and is zero for supported motions.
- The task pause/resume callbacks at `0x005956b0`/`0x005956d0` operate on
  effect handle `0x88`, not sound handle `0x8c`. Simulation pause therefore
  freezes translation without suspending the looping audio clock.

Each motion owns its mixed SFX source, independently of script sound IDs.
It starts once on activation, stops on completion/reset/component unload or
destruction, and participates in `giStopSoundAll`. Disabled objects pause
their owned source alongside the existing motion freeze; re-enabling resumes
it. Stored unfinished motion starts one fresh loop when restored, without
serializing audio handles or playback offsets. Completed restored motion is
silent. Saving mid-cutscene still does not persist arbitrary script
continuation; a saved script player lock can remain set.

Validation: all 63 PAL4 tests pass with original assets. Regressions cover
sound ownership, pause/resume, repeated-touch suppression, finish/reset/drop
cleanup, component unloading, M07/M08 metadata and finite activation counts.
Affected all-target checks, release build and formatting pass.

Live M07/6 `NO006_key` executes original `func7004`, with both `giGOMTouch`
calls verified in VM trace. `NO006` starts its `wc001` source once. Saving at
elapsed 0.0997111 restores Y 98.1254 and one replacement loop; stepping one
second reaches Y 119.9254. Replacing the scene stops the owned loop, and
restoring the interrupted save starts exactly one new loop. Completion
stops it at Y 204.95169; settled save/load retains that pose without replay.
The owned test process and slots 96/97 were removed; existing slots 1-5 were
untouched. M07/1's door trigger correctly refused the uninitialized route
fixture's prerequisite, so no live Hua Rong puzzle parity is claimed.

### Native linked door-key interactions

All 14 surveyed M07 door keys now accept their complete `(2, 3, 17)` program
through physical F interaction and `/v1/object/interact`, even though their
fixed `research_function` is empty. The program starts its non-waiting
script, plays the handle action once and holds its end pose, then touches
the linked door after the authored predecessor-relative delay. Task 17's
optional wait keeps the key program running until its target finishes or
is disabled; it never restarts the target every frame.

Read-only native evidence:

- Script-task startup at `0x00597faa` checks the authored wait field; zero
  sets the task's finished byte after launching the script, without waiting
  for script completion. The selected keys all call original M07 `func7008`,
  which plays `we199` once.
- The task group (`0x005ec0b0`) marks that script task running on startup
  and records its finish time on the next scan. The handle action's mode-1
  wait is zero, so it still needs a strictly later group clock. Touch only
  admits the program. The key queues its callback at task startup in the
  raw-name-ordered world-object scan, through the same gate as other GOB
  script tasks; the callback runs on the next VM tick.
- Action-task update `0x005927a8` observes animation completion, decrements
  its action count, and holds the final pose when the count reaches zero.
  The selected keys use action `B`, count 1.
- Task readiness at `0x005ebed4` waits for predecessor state 4 and compares
  elapsed time minus predecessor finish time with the authored wait.
  This dependency-relative comparison is strict (`>`), not `>=`.
  The selected keys delay task 17 by 0.3 seconds after the handle animation.
  The link uses the running group clock, not a new accumulator started at
  animation completion. In the native predicate, a stored clock of `4.3f32`
  and finish time of `4.0f32` already pass the authored `0.3f32` wait.
- `0x00598adf` activates the named target through vtable slot `0x50`,
  passing the source object's position. Offset `0x50` in the task latches
  that activation. `0x00598af7` implements the optional completion wait;
  the target's `0x005a1650` getter tests both machine task groups.
  The readiness scan calls startup (`0x00598a80`), which clears the latch
  but does not touch the target. The next simulation scan calls update
  (`0x00598aa0`) and can touch the door even with zero delta.

The selector requires manual, non-repeating, non-stored, single-use machines,
empty research callbacks, no inventory/leader/marker/collision/disappearance
requirements, wait mode 1, zero expected durations, a non-waiting script,
one-shot action and a finite nonnegative link delay. Before consuming the
key, startup verifies the scene script function, playable animation and a
fully supported movement target. Missing or unsupported links cannot
partially execute a key program.

Hidden/disabled/exhausted keys are ineligible. Physical input applies the
existing nearest-object distance and height checks; named interaction
bypasses distance but preserves height eligibility. `giGOMTouch` resolves
the object and invokes its touch virtual at `0x005d3f10`. The machine touch
handler at `0x005a1400` does not use the caller position, so scripted touches
of supported keys bypass both distance and height. They still admit the same
one-shot program and queue its callback only when task 2 starts.
Delay/cursor progression uses the simulation gate; armatures retain the existing engine animation
clock. Reset cancels a pending link without recharging the consumed key or
rewinding an already-activated door. Scene replacement discards pending
non-stored key programs. Native store flags still govern door persistence:
the M07/2 `door02` and `door03` motions are non-stored and reset on reload.

This does not implement stored switch cursors, inventory-conditioned
activators, task 15 controllers, arbitrary compound/parallel script tasks,
or platforms/riding. The supported key programs still require a supported
movement target for their outgoing task 17 link.

Validation: 66 PAL4 tests pass with original assets, including all 14 key
records, linked movement targets and animation assets, physical eligibility,
strict delay/animation ordering, optional target wait and reset cancellation.
Affected all-target checks and release build pass. Live M07/2 `door02_key`
executes `func7008` (verified in VM trace), starts its linked door once,
rejects repeated activation, and finishes at Y 194.6369. Non-waiting
`door03_key` likewise finishes at Y 187.637. Replacing the scene before a
pending link fires prevents activation with simulation running. A synthetic
physical F tap near `door02_key` also runs the original script and activates
the linked door. The owned game process and temporary slots 96/97 were
removed; existing saves were untouched.

### Native scripted object translation

`giGOBMovment(name, duration, x, y, z, wait)` now schedules a scene-local,
absolute linear translation instead of snapping the object. The old
argument labels were wrong: the first float is **seconds**, not X; the
last float is **Z**, not yaw. Rotation and scale are unchanged.

Read-only native evidence from the local original executable:

- `0x005e6fd5` reads the second, third and fourth floats as a target vector.
  `0x005e7028` checks the first float against zero; `0x005e70d6` stores
  that float as the task duration at offset `0x3c`.
- `0x005e70a0` stores the object at task offset `0x20` and captures its
  current position into task offsets `0x30..0x38`.
- Update `0x005e7120` accumulates elapsed seconds, clamps at duration,
  and uses `0x00661bf0` with mode 0 independently for X/Y/Z. It writes
  only the absolute position through the object vtable, not rotation.
  Nonpositive duration or a disabled object completes without snapping.
- `0x007dbc50` stores the trailing boolean as a wait flag. Task startup
  `0x007dbd00` suspends the owning script only when that flag is set;
  `0x007dbd20` marks completion.
- Task manager `0x007dd110` replaces an earlier task with the same
  operation ID and object name, finishing the old task before deletion.
  Translation's operation ID is 5.

The runtime retains non-waiting translations independently of their script
call. Waiting calls yield on their own completion token; replacement,
disable and unload release that waiter. Simulation pause freezes progress,
fixed stepping advances it deterministically, and fast-forward accelerates
it with the existing script-motion multiplier. Nonfinite authored duration
or coordinates are rejected defensively. These are transient script tasks,
not stored GOM programs; arbitrary VM continuations are still not saved.

Validation: 68 PAL4 tests pass with original assets, including linear
position-only translation, invalid timing, disable completion, replacement
and unload lifetime checks. Affected all-target checks and release build
pass. Live original M07 `func7004` raises `dy`/`NO006`, then the original
`ev_M07_6_3` route runs `func7005` and enters M07/7 through `func1023`.
Its non-waiting three-second ladder translation starts at
`[-1294.7418,96.573105,1749.4895]`, reaches
`[-1287.2418,159.57312,1749.4895]` after 1.5 simulated seconds, and finishes
at `[-1279.7418,222.5731,1749.4895]`. Pausing retains the midpoint exactly.
M17 `closeDoor` also executes its original non-waiting `giGOBMovment` with
correct XYZ and stack cleanup (24 bytes). The broader M17 `func2002`
waiting-call route stopped at its preceding `giPlayerEndAction`; its
later movement was not validated live. This is not a claim of complete
M17 puzzle or animation-lifecycle parity.

### Silent non-floating rollback programs

Complete `(16,0,6)` programs now cover M13/1 `SO003`, M17/5
`move1` through `move8`, and Q04/Q04C `MO003`. These ten original
records are silent, effect-free, non-stored and non-floating with clip
disabled. Inventory/leader conditions, disappearance, sounded rollback
programs and Q04/Q04CY's stored/clipped variant remain rejected as whole
programs. The separate floating subset below uses the same task-group lifecycle.

The primary group runs the delayed start-pose task, outbound movement
and delayed rollback barrier. Its secondary group runs the return
translation for the same duration, reapplies the configured start
position/rotation with the original start-task delay, then settles its
cleanup barrier. Movement startup `0x00595120` captures the actual position
for each leg; the return targets the outbound leg's captured start, not an
assumed load-time position. Task 16 startup `0x005981c0` changes position
and rotation only, preserving current scale.

Group append `0x005ec010` links each generated task to its predecessor.
Readiness retains strict predecessor-relative `>` delays. Starting a task
does not advance its movement in that tick, and `0x005ec0b0` recognizes a
completed group on a later tick. Machine update `0x0059f000` keeps the
mechanism running through both groups and only then permits repetition,
honoring the remaining activation count. Eligible automatic programs
start on scene installation; reset cancels pending groups/repetition.
Disabled objects and paused simulation do not advance the program.

Validation includes all ten original records, captured-start regression
cases, strict delay/frame boundaries, return interpolation, disable/reset,
automatic repetition and finite counts. All 72 PAL4 tests pass with original
assets, along with affected all-target checks, release build and formatting.
Live M13/1 `SO003` moves from
Y `169.0797` through outbound midpoint `167.8297` to `166.5797`, then
returns through `167.8297` to `169.0797`. Pausing holds the midpoint
exactly. A second cycle starts only after the return-pose and cleanup
tasks settle. Floating traversal is covered separately below; task-15
controllers remain unsupported.

### Linear floating platforms and actual mesh contact

The first supported moving-platform subset consists of five complete,
silent, effect-free, non-stored `(16,0,6)` programs: M15/2 `trans05`,
`trans06`, `trans13`, and M17/2 `trans01`, `trans02`. Their original
start/rollback delays are preserved, as are both movement legs and
settlement boundaries. They require automatic floating activation and
touch type 1; the native constructor forces unlimited activation count
for this type, including M17's authored count of 1. This does not imply
automatic repetition or manual player interaction.

Eligible empty-task surfaces, including M08/2 `floor02`, also participate
in collision and rider selection. M08/2 `floor01` remains excluded because
its waited script task has no complete implementation. Stored/clipped,
disappearing, hidden, tilted, condition-dependent, sounded, combined-motion and
controller-based programs remain gated. A complete program must also have
actual rigid mesh geometry before any authored floating motion is enabled.

Clean-room native evidence from the original local executable:

- Floating vtable `0x00849d00`, constructor-property reader `0x0059ce10`
  and activation setter `0x0059ceb0` establish floating metadata,
  unlimited touch-type-1 count and automatic activation. Geometry
  registration is `0x0059cd20` / `0x005fe430`.
- Moving-navigation selection `0x004290d0` intersects platform geometry,
  chooses the highest eligible surface and owns one rider, rather than
  carrying every nearby actor. Boarding tolerance getter `0x0059c390`
  returns 15 world units. Boarding/leaving callbacks are `0x0059cf10`
  and `0x0059cf80`; touch-type-0 task activation is not enabled here.
- Floating update `0x0059c430` captures the prior pose, advances machine
  tasks and transports the current party leader by translation plus yaw
  around the platform pivot. Yaw-only changes do not carry the rider.
  The position uses the platform's turn even when the heading has a special
  case: if an upright rider's composed yaw cancels exactly, the decomposed
  rotation axis has zero Y. The carry code leaves the old yaw in the
  additive rotation argument (`0x0059c641`–`0x0059c699`, `0x00665990`).
  In a native FLOAT replay, a rider facing 90 degrees on a deck translating
  by `(10, 5, 20)` and turning -90 degrees ends facing 180 degrees, while
  its position still orbits by -90 degrees. Both -89.999 and -90.001
  degrees use the ordinary composed heading instead.
  Its final service calls refresh `palColorMiniMapManager` and
  `palFloorAttributeProcessor`; they are not camera-follow calls.
  The floating update calls the machine update (`0x0059c46b`) and
  carries the rider before returning to the name-ordered GOB registry.
  OpenPAL4 runs supported authored floating motion and carry together at
  the platform's GOB slot, rather than on opposite sides of the world pass.
  The carry snapshot is taken at that slot, not at frame start:
  `giGOBMovment` updates through the script task manager (`0x007dcb03`)
  before the GOB pass and uses the FLOAT position setter (`0x00665800`),
  so that translation is already in the baseline and does not carry the rider.
  An empty FLOAT machine, such as M08/2 `floor02`, likewise does not carry
  the rider when only that scripted translation occurs.
  A loaded M17/2 `trans01` fixture observes both poses immediately before
  and after that slot and verifies the rider is not carried again afterward.

The engine now shares live dynamic mesh colliders with existing script floor
queries, including script ray casters created before GOB loading. Root-pose
changes rebuild the cached world-space triangles; disabled dynamic entities
do not collide. Static floor/wall behavior stays unchanged. Rider selection
requires actual downward mesh contact within the native height tolerance,
independently of the static floor, and carries only the selected leader.
The former static-floor veto was removed after rechecking native selection;
see the sequential-return section below. Reset clears ownership.
Gameplay menus freeze authored world motions
and linked switches rather than allowing platforms to move during menu-only
updates. Camera ownership remains with the existing party/cutscene controller.

Validation: 75 PAL4 tests with original assets and both engine collision-world
tests pass, including whole-program exclusion, leader-only/yaw transport,
late script-caster registration, transformed mesh queries and restarting a
returned platform despite its authored single-use count. Affected all-target
checks, release build and formatting pass. Live final-build M17/2 `trans01`
carries the leader from Z `-435.09232` through `-66.96835` and back to
`-435.09232`; pause and an open gameplay menu hold both poses exactly.
Off-mesh actors and actors above/below the height tolerance are not carried.
The original p7 controller can walk on the moving mesh and continue riding.
`trans02` carries the leader from Y `286.368`, Z `-1494.8983` to
Y `227.16798`, Z `-1704.6395`, matching the platform delta in all axes.
This replay predates PAL4 camera telemetry in `/v1/state`.

### Manual linear puzzle platforms

Five additional complete silent, non-stored `(16,0)` programs are enabled:
M15/1 `JPuzzleE_2`, `JPuzzleE_3`, and M15/2 `JPuzzleG_4`, `JPuzzleG_8`,
`JPuzzleI_4`. These touch-type-1 platforms are activated by original
`giGOMTouch` calls, not by walking onto them. No new direct player/agent
interaction handler is added. Boarding-triggered taskful platforms in the
original corpus instead use task 2 scripts or controller compounds; none is
a plain `(16,0)` program. Singleton task 2 support is described below;
unsupported controller compounds remain gated.

The two-task floating path uses the same native strict delay and separate
start/update/completion frame rules as rollback groups, without inventing a
third cleanup/rollback task. Task 16 applies authored position/rotation only,
preserving current scale (`0x005981c0`). Task 0 captures the actual position
when movement starts (`0x00595120`), rather than always interpolating from the
load-time anchor. Activation remains busy until group settlement; reset
cancels the complete group. Existing ordinary-machine motion behavior is
unchanged. This initial slice excluded stored, sounded, tilted and clipped
variants; the upright stored/sounded extension is described below.

Further tracing of native rider selection `0x004290d0` shows that a missed
intersection or a rejected new candidate does not clear the previously
selected platform. Stationary supported riders now retain ownership across
missed/height-ineligible queries. Actual actor motion or teleport requires
fresh mesh contact, as do leader changes, disable and reset; a nearer static
floor still prevents a new platform selection. GOB anchors are not guaranteed
boarding points: initial G4 transport is validated at an actual mesh contact
offset `(40,8,-40)`, not by assuming the anchor lies on the surface.

Validation: all 77 PAL4 tests with original assets pass, together with affected
all-target checks, release build and formatting. New tests cover strict
two-task delays, captured movement start, scale preservation, busy settlement,
disable/reset and stationary rider retention versus actor/leader changes.
The original-asset acceptance test lists exactly the five manual plus five
return programs and continues rejecting other taskful platform families.

Live clean-build original callbacks `ctrlE_2` / `func7005`, `ctrlG_2` /
`func7007`, and `ctrlI_2` / `func7009` activate all five new programs.
E2 moves from Y `717.8903` through `700.1631` to `587.8903`; E3 moves
through Y `679.0853`, Z `-234.37239` to Y `589.8353`, Z `-51.757263`.
G4 reaches X `-5718.7383`, Z `-2091.29`, G8 reaches X `-5581.0386`,
Z `-2138.7874`, and I4 reaches X `-981.2167`, Y `4487.258`,
Z `1474.0789`. Selected riders match platform deltas at the observed
midpoints; G4/G8/I4 retain their actual surface offsets through the endpoints.
Pause holds both poses exactly. Teleporting an E-platform rider away stops
transport immediately without stopping the platform. Temporary slot96 and
the owned validation game are removed/stopped after testing.

### Compound-task evidence and remaining scope

The full 588-record census distinguishes empty floating programs (146)
and single-script floating programs (127) from ordinary machine tasks.
Eligible empty surfaces, eight translation-only return platforms, eight combined
translation/yaw return platforms, twenty-six manual linear platforms, three
automatic linear platforms and complete single-script boarding programs are
enabled. Floating auto-disappearance is overridden by the native
class, as detailed below; it is not a missing disappearance lifecycle for these
platforms. Clipped combined-motion variants, stored rollback programs,
controller lifecycles, native
minimap/floor-attribute refresh and wider original-route checks remain incomplete.

The retail ground-success branch refreshes two independent consumers. Player
walking at `0x00427605`–`0x00427624` submits the accepted position and facing
to `palColorMiniMapManager`, then calls `palFloorAttributeProcessor`. The
`giPlayerSetPos` (`0x005dfb30`) and `giPlayerCurrentSetPos` (`0x005dfda0`)
also call both, in reverse order, only after a floor hit for the leader
(`0x005dfbfe`–`0x005dfc1d`, `0x005dfe57`–`0x005dfe76`). The position is
published first. These calls probe up `0.35` and down `2.53` actor
diameters (not the walking drop of `0.53`); the final `0x00428a90` query
does not write a snapped actor position. The attribute processor
(`0x004207a0`) reads the three prelight colors
from the active support atomic's selected triangle. It updates the RGB-derived
attribute only when two vertices agree on a value different from the current
one. Separately, the majority of the original vertex alpha bytes selects
the field encounter's arena key; three distinct alpha values reset it to zero
(`0x00420897`–`0x004208dd`, initialized at `0x0040bd80`). A support without
prelight leaves both cached attributes unchanged. The ordinary and alternate
field encounter paths pass the world name and cached alpha to the same arena
resolver (`0x004346df`–`0x004346e6`, `0x005a874e`–`0x005a8755`). It tries
raw alpha, alpha + 1, alpha - 1, then zero, truncating each probe to
`100 * alpha / 255` before querying `Pal4db.CombatScene.FLOOR`
(`0x0041f590`, `0x0041f700`). For example, M17 keys 20, 30 and 40 select
M17B, M17C and M17D; the block name never participates. An empty lookup
supplies `x`; OpenPAL4's existing arena loader falls back to M01 when the
requested pack is absent. Scripted battles keep their explicit arena.
The floor processor forces alpha to `255` for the RGB lookup
(`0x00420829`–`0x00420862`, format `0x500`), then resolves the sound path at
`0x00420960`. A missing key selects the empty path, not a generic step
sound. Confirmed registrations include RGB `(255,204,153)` → `WF011.wav`,
`(153,51,0)` → `WF013.wav`, `(255,153,0)` → `WF015.wav`, and
`(150,150,150)` → `WF017.wav` (`0x0041fb82`–`0x0041fe30`). All four colors
occur in the shipped Q01/Q01 support mesh `Q01_floor.dff`, alongside slightly
different neighboring values; do not round those values to a palette
entry without evidence. The player registers `FL` and `FR` at
`0x004232d7`–`0x004232f9`. Both use the callback at `0x00421b80`, which reads
the cached path and emits it at the actor's current position only when
nonempty (`0x00421be3`–`0x00421c1d`). The shipped locomotion clips author
both markers at clip-specific times: for actor `101`, walk `C02` uses `FR`
at 0.172414 s and `FL` at 0.758621 s. Ordinary run selects `C03`
(`0x0042748e`–`0x004274c3`); `C04` is a separate action with its own `FL`
at 0.379310 s and `FR` at 0.896552 s. Do not replace these authored markers
with a uniform interval.

The separate timed foot **effect** is driven by GOB class 10 (`OBSTACLE`),
not by ordinary locomotion or floating-platform carry. The registration at
`0x005b6581`–`0x005b6595` assigns constructor `0x005a3dc0` to type 10;
vtable `0x0084a1a0` selects update `0x005a3fd0`. Suction, active thrust,
and decaying thrust each submit a displacement and then advance the
same leader-controller accumulator (`0x005a40ec`–`0x005a4100`,
`0x005a41fa`–`0x005a420e`, `0x005a4282`–`0x005a4296`). The timer advances
on each submission even if the movement is rejected. At or above
0.2 seconds with a nonempty cached path, it resets to zero and dispatches
`0x00424ef0` (`0x00426120`–`0x004261c5`). The comparison uses the unrounded
sum, not the float just written back to the accumulator. If the stored
clock rounds up to the threshold, the next submission can dispatch even
at zero delta. That dispatcher uses the path
as an effect selector; it does not play the WAV. It selects `foot_2` for
`WF011`, `WF013`, `WF015`, or `WF017`; `foot_1` for `WF023`, `WF041`, or
`WF037`; `foot_0` for `WF021` or `WF039`; otherwise it starts no effect.
The three EFT assets are under `Effect/script`. The field `FL`/`FR`
callback calls this same effect selector after its separate positional
WAV call (`0x00421c22`–`0x00421c36`; installed at
`0x004234fe`–`0x00423515`).

Obstacle displacement itself (`0x00427e30`) sweeps through the active
support's collision function (`0x00428930`), then resolves floor support.
It publishes movement, minimap, and floor attributes only when the floor
query succeeds (`0x00427f78`–`0x00427fde`), before that submission's
timer call. OpenPAL4 resolves suction first and then active or decaying
thrust through the shared field collision and support queries. Each
submission starts from the last accepted position; a floor miss leaves
both the actor and cached support color unchanged. The minimap consumes
each accepted position in order, preserving intermediate exploration
before drawing the crop at the final position. Advancing the timer
once per frame would miss cases such as suction and thrust both
submitting in the same update.

The visual dispatch initializes a one-repeat root (`0x00424e1e`–`0x00424ec1`,
`0x0062fcf0`). It copies the `hook_ef_bottom` world translation into the
root (`0x0062fe9f`–`0x0062feb6`, `0x00627f20`), then copies the actor's
Euler angles (actor `+0xa0`) through `0x00639590` and `0x00627f90`.
`0x00629cc0` applies these angles about X, Y, and Z before translating
by the saved hook position. Neither value follows the actor. The dispatch
is also conditional on a bound actor and
hook, a nonzero controller mode, the scene/control-mode switch (`+0x70`),
and no active native climb controller (`+0x2dc`, entered via `0x0059ad73`).
These guards run after the timer's reset, not before accumulation.
The retail console registers `setControlMode` at `0x005ba5dc`; its handler
(`0x005bc3e0`) converts the first argument with the native decimal parser.
A result of `1` selects interior control and stores zero at `+0x70`;
other results select exterior and store one (`0x004261d0`). With no
argument pointer, it reports usage without changing the switch. A native
replay verified `1` and `+01suffix` select interior, and `0` and `-1`
select exterior. This does
not write the separate gait field (`+0x84`). Obstacle slow sets that gait
to zero, saves the previous gait, and restores it on expiration
(`0x00426379`–`0x00426385`, `0x00426478`–`0x00426487`).
`Pal4db.Scene.TYPE` is bound at row offset `+0x34` (`0x004ff787`–`0x004ff798`).
Both block transition paths (`0x00519374`–`0x00519386`,
`0x00519760`–`0x00519772`) disable the switch for `TYPE == 1`, enable it
for other values, and leave it alone when no row matches. For example,
Q01/N01 disables it; Q01/Q01 and M17/2 enable it.

Native climb ownership is installed by GOB type 4, not EVF class 4.
Registration `0x005b64eb`–`0x005b64ff` binds the type to factory
`0x0059a920`. Activation reads `PAL4_GameObject-climb-posXA/YA/ZA` and
`posXB/YB/ZB` (`0x0059ab39`–`0x0059ac44`) and installs the embedded
controller via `0x004260b0` (`0x0059ad73`). It waits for entry alignment,
faces the segment and selects `C04` or `C05` (`0x00421e20`–`0x00421e90`),
then snaps at the endpoint and releases ownership through `0x004260e0`
(`0x00421f3e`–`0x00421fa0`). While it owns movement, the foot visual
dispatcher is suppressed, independently of the obstacle timer reset.
The 271 GOB files in the original `scenedata.cpk` contain no type-4
record, also confirmed against the loose copies. There is no authored
replay fixture for this controller in that corpus; Q01's scripted ladder
exceptions do not establish native climb ownership.

OpenPAL4 carries raw prelight with the winning support hit. It refreshes
the cached RGB and arena alpha after ordinary movement accepts that support,
without changing the floor height, ties, or platform handoff. The active leader's
`FL` and `FR` markers play the cached sample through the Sound channel at
the actor position, with reference and maximum distances of 300 and 600
respectively. The two scripted position bindings also refresh the cached
surface without snapping the authored position or refreshing for another
party member. In ordinary field control, both the markers and the
per-obstacle clock queue the same visual one-shots with the current hook
position and actor rotation; only the markers play audio. The standalone effects retire
their temporary scene geometry on completion. OpenPAL4 applies the authored
scene switch to both visual dispatch paths, without affecting marker WAVs
or the obstacle clock. The **Control mode** button in the PAL4 debug overlay
provides the typed interior/exterior equivalent of the retail console command.
A matching block row restores its authored mode on load; a missing row
preserves the current mode. Active obstacle slow independently suppresses
visual dispatch, but not force submission, clock consumption, or marker WAVs.
Native replay admitted gait modes 1 and 2 in exterior mode, then rejected
the same dispatch when either the gait or exterior bit was zero or the
climb pointer was non-null. OpenPAL4 has no authored native climb controller
to attach that guard to. Q01's scripted ladder is not used as a substitute.
Retail carry publishes the
rider's new minimap position and calls
the same floor processor (`0x0059c682`–`0x0059c6c2`). The translation path
does not reselect support before that call. The floor processor reuses the
active movement selector (`+0x08`), not the separate rider latch (`+0x7c`)
or a fresh ray at the carried position. OpenPAL4 publishes the transported
position to the minimap and preserves the cached sound and alpha until the next
accepted floor selection.

The Q01/Q01 crossing fixture uses adjacent triangles with world centroids
`(413.08, 61.25, 246.02)` and `(455.12, 64.66, 193.74)`, obtained by applying
the floor atomic's frame translation. The owned-data test casts against
`Q01_floor.dff`, obtains `WF011` and `WF013` respectively, and verifies that
the `C01` to `C03` change starts a fresh event clock, with no sound or effect
before either authored marker, and both mixer playback and a `foot_2` request
after it. A separate owned-asset fixture runs all three one-shots to
completion and checks that their render quads leave the scene. The Q01 fixture
also verifies the scripted probe can refresh above walking range but
leaves the cached sound untouched on a miss or for a nonleader.

The native evidence distinguishes controllers from rollback scheduling:

- Task 15 (`0x00592d60`) unregisters its target through `0x0051c4f0`.
  A nonzero control value then calls target vtable slot `0x9c` and
  registers it again through `0x0051c430`. For machines that slot is
  `0x005a1990`: it changes active state, destroys both task groups,
  clears running flags and auto-starts eligible machines. The manager
  also removes/adds rendering and collision participation. A plain
  `set_enabled(true)` would omit this reset/restart behavior.
- Task 6 is a **rollback program**, not a disappearance or instant reset.
  Dispatcher `0x0059fb5a` creates the task whose start is `0x00597190`.
  Its readiness (`0x00597200`) requires other tasks to finish. Startup
  calls the predecessor's rollback vtable slot `0x10`; movement rollback
  `0x005953d0` creates another task 0 with the original movement's
  captured start as its target and the same duration. It recursively
  rolls back earlier tasks into the secondary group. Thus `(16,0,6)`
  must complete its return leg before repeat/settlement, not merely
  play the outbound translation. The silent non-floating subset above
  now implements this lifecycle; other task-6 families remain gated.

The corpus has 19 `(16,0,6)` entries, including floating transitions and
automatic M13/M17 machines with authored start/rollback delays. Wider
task 10 variants, task 11-14 controllers, task 19 timers, task 20/21 quake
lifecycle, inventory conditions and task 2 within larger compound programs remain
completion prerequisites. No unsupported compound or platform program
has been partially enabled.

### Boarding-triggered script platforms

All 127 original single-task `(2)` floating programs are now eligible:
115 M08/2-4 recovery surfaces and 12 M15/2 visibility-puzzle surfaces.
116 tasks author `script_wait=1`; the other 11 author `script_wait=0`. The
three start-relative waits have no predecessor and the same zero-delay
readiness as the finish-relative singleton tasks. Registration still requires
actual rigid-mesh geometry and a resolvable scene script function. Tilted
script surfaces use the complete authored mesh transform; eligible tilted
manual linear programs are covered by the extension below. Registration runs
during scene finalization, after the script module is available, rather than
during the earlier GOB stage.

Native dispatcher `0x0059f957` creates task 2 and configures it through
`0x00598040`. Startup `0x00597df0` registers a separate script context
as `palGameOMTask_script[function]` to suppress duplicate entries
(`0x007dc8f0`). Startup skips dispatch and marks the task done only when
the player controller is locked and a script context is present (assuming
a valid configured task). Nonwaiting tasks also set the completion flag at
startup; waited tasks poll the **bare** `palGameOMTask_script` key through
`0x00597ff0` / `0x007dd320`. Executing the native poll with a live qualified
entry and then a live bare entry confirmed that only the bare entry holds
the task open. The group observes the flag on its next update, so the
qualified callback can outlive either task variant. This applies to the
modeled boarding, timer, and item-activation paths; their callbacks are
queued for the next script tick. Boarding is an edge, not a continuous proximity trigger:
`0x0059cf10` starts touch-type-0 programs only on first contact, and
leaving (`0x0059cf80`) only clears boarding. Script contexts are independent
of the task object's running flag: resetting/disabled polling does not
silently destroy an already launched script. Scene replacement does clear
the outgoing task contexts.

The AngelScript host now retains separate operand stacks, registers,
string-result registers, caller stacks, immediate-mode flags and suspended
continuations for each task script, sharing the existing engine services,
globals and string-handle heap. The newest queued task suspends older
tasks and the story without overwriting their contexts. New interaction dispatch
waits until the active task scripts settle; observer busy/idle status
includes the independent contexts. Pause and gameplay menus freeze task
clocks and execution together.

M08's original `func7004` locks the player, clears other contexts, runs a
white-flash recovery and moves the current leader to its authored fallback.
The formerly empty `giScriptClearCTXButCurrent` now implements the native
clear-except-current behavior verified at `0x005d6870` / `0x007dc970`,
including a hazard cancelling a suspended story script without cancelling
itself. White flashes now render and respect synchronous waits. Player
blend requests preserve both asynchronous timing and synchronous completion,
including cancellation on scene change. Flash interpolation advances in
simulation updates; painting occurs in the director's UI layer, before
scene updates, so paused frames still draw the current flash. An interrupted
white recovery is cleared when the replacement scene is installed; existing
black-fade behavior is preserved. The engine still lacks per-entity
alpha: player blends preserve visibility endpoints, not native smooth
alpha interpolation. Existing effect and special camera-mode sysfn stubs
are not claimed as visual parity.

M15 `func7022` calls the original shared `func7021`, which reads and changes
object visibility and plays the matching switch sounds. The acceptance test
checks all 127 functions and both recovered callback
families while continuing to reject the M14 controller compound.

Executing the original visibility helper also exposed a VM call-frame bug:
`func7021` takes ten arguments, reads argument zero at the callee's frame
pointer, and ends in `RET 10` (argument words, not bytes). CALL now establishes
a separate callee frame; signed frame offsets address the remaining
arguments, and RET restores the caller's frame and removes its arguments.
This is separate from CALLSYS, whose handlers still pop their declared
arguments themselves. All twelve original `func7022` through `func7033`
callbacks execute to helper completion in the focused original-bytecode test.

Validation: 98 PAL4/VM tests including original assets pass, as does the full
shared-crate baseline, affected all-target checks, release build and formatting.
Live mesh boarding at M08/2 `floor01` invokes `func7004` without a main story
context, reports busy, paints a white frame (RGB mean about 254), and recovers
to `(510.35,8.04,798.16)`. Excess height does not trigger it; pause freezes it;
re-entry triggers again; replacing the scene while white removes both the
outgoing context and overlay. M15/2 `trans22` invokes `func7022` /
`func7021` and hides `trans24`; stationary contact does not rerun it.
Waited `trans31` / `func7031` pauses and settles normally. The existing
`ctrlG_2` manual callback still carries the G4 rider with exact `(40,8,-40)`
offset through its endpoint. Owned validation games and slots96/97 are
removed after testing; user slots1-5 and the asset submodule are untouched.

### Stored and sounded linear platforms

Six further complete upright, unclipped manual `(16,0)` programs are enabled:
M15/1 `JPuzzleB05`, `JPuzzleB06`, `JPuzzleD_1`, `JPuzzleD_9`,
`JPuzzleE_5`, and M15/2 `JPuzzleF_6`. All except E5 are stored. B5, B6
and E5 use `wc009`; D1 uses `WE136`; D9 and F6 are silent. Sounds must
still have the verified `sound_time=-1` loop lifetime; finite-count sounds
and effects remain rejected. Auto-disappearing A5/B4/C5, clipped G7 and
automatic H1/H3/H11 programs remain gated even when the same script also
touches supported objects. Tilted D2 and F1/F2/F5 are covered below.

Stored floating progress now records both task clocks/phases, movement's
captured start and the complete current transform, in addition to the research
count and elapsed movement time. Delays, the frame separating task startup
from movement, and the final busy-settlement frame all survive reload.
Snapshots preserve scale and any position captured after task 16, rather than
reconstructing every save from the load-time anchor. The save path refreshes
stored poses even if simulation is paused. Invalid/nonfinite snapshots are
rejected before changing the entity. Reset cancels the group and subsequent
saves retain the reset pose.

Floating audio starts at task 0 startup (`0x0059525f`), not when the containing
program is activated: B5's authored half-second predecessor-relative delay
must remain silent. Its owned loop lives through movement completion until
the group cleanup frame, then stops. Existing reset, disable/resume,
stop-all and unload ownership rules are retained. Restoring a running
movement creates one fresh loop, without saving backend handles or playback
offsets; waiting and fully settled programs restore silently. Ordinary
machine sound timing is unchanged.

Validation includes 102 PAL4/VM tests with original assets, affected all-target
checks, release build and formatting. Focused tests round-trip every task
phase, captured starts, nonuniform scale, settlement and reset, reject malformed
snapshots, and execute all six original movement definitions to their targets.
The original-asset selector now accepts exactly sixteen linear/return programs.
Live original B/D/F callbacks move the new supported objects. B5/B6 restore
their exact saved midpoints and reproduce the same next eight simulation
steps; F6 does likewise and retains its completed pose after reload. D9 keeps
its actual `(40,8,-40)` rider offset through movement and a mid-motion reload.
Pause freezes poses exactly. Logs verify wc009/WE136 startup, scene-replacement
cleanup, one fresh loop on unfinished restore and final group cleanup.

### Fixed-pose tilted linear platforms

Twelve further complete manual `(16,0)` programs are enabled: M15/1
`JPuzzleA01`, `JPuzzleA03`, `JPuzzleD_2`, `JPuzzleE_8`, and M15/2
`JPuzzleF_1`, `JPuzzleF_2`, `JPuzzleF_5`, `JPuzzleG_2`, `JPuzzleH_8`,
`JPuzzleI_13`, `JPuzzleI_14`, `JPuzzleI_9`. They retain their full authored
pitch/roll, including equivalent 180-degree Euler poses and small nonzero
exported angles. No angle snapping or flattening is applied. Task 16 sets the
fixed pose; task 0 translates it without interpolating pitch or roll. Only
this manual linear path loses its earlier zero-pitch/roll restriction;
rollback and unsupported compound gates are unchanged.

Native floating update `0x0059c430` records the previous position and scalar
yaw, ticks its machine program, then transports the selected leader when
translation changes. It does not impose the platform's fixed pitch/roll on
the actor. The existing rigid dynamic collider already bakes the complete
world transform and refreshes it when the root moves. New regressions verify
sloped and flipped mesh hits with nonuniform scale through both native and
shared script floor queries, and verify that translated riders stay upright.
At this stage the original-asset selector accepted exactly 28 linear/return
programs: 23 manual programs plus five return platforms. A5/B4/C5 were initially
held behind their authored auto-disappearance flags, and automatic H1/H3/H11
were also deferred. The native-property normalization below resolves those
gates; clipped G7 remains rejected.

Validation: 26 focused PAL4 mechanism/platform tests with original assets and
two engine collision tests pass, along with affected all-target checks,
release build, formatting and diff checks. Original-bytecode A/D/E/F/G/H/I
callbacks reach all twelve new authored endpoints. A1 carries a rider at
actual mesh offset `(40,8,-40)` while descending and restores its unexpired
1.7-second movement delay, subsequent trajectory and riding across save/load.
Sloped E8 keeps the same selected offset through translation. Flipped F1
requires a different mesh contact (its anchor is valid; the E8 offset is not);
its rider and exact in-flight trajectory survive reload. Completed F1/F2/F5/H8
poses also reload exactly. Pause freezes settled poses, and live checks confirm
that G7 and H1/H3/H11 remain unmoved. Existing sound ownership covers the new
A1/F5/H8 `WE136` loops without leaking them on completion or reload.
Owned validation games are stopped and temporary slots96/97 removed afterward;
user slots1-5 and the pre-existing dirty asset submodule remain untouched.

### Native floating metadata and automatic activation

The original floating class overrides generic authored properties. Base reader
`0x00599524` reads `PAL4-GameObject-object-auto-disappear` through the property-name
pointer at `0x008b86ac` and stores it at object offset `0x190`. Floating reader
`0x0059ce10` calls machine reader `0x005a1720` (which calls the base reader), then
explicitly clears `0x190` at `0x0059ce2a` when floating parameters are present.
It reads floating auto-touch and touch-type into offsets `0x2d4` and `0x2d8`.
For touch-type 1 it also forces research count `0x198` to `-1` at `0x0059ce9b`.
Therefore authored disappearance/single-use flags do **not** make these ordinary
floating motion programs disappear or become exhausted after their first use.
Non-floating machines retain their previous disappearance gate.

This enables M15/1 manual `(16,0)` programs `JPuzzleA05`, `JPuzzleB04`,
`JPuzzleC05`, and automatic silent `(16,0,6)` return platform `trans04`.
A5/B4 retain stored motion phase/pose; C5 and trans04 remain nonstored.
B4 uses the existing owned `WE136` loop with startup at task-0 activation and
cleanup only after group settlement. All four keep rendering and actual mesh
collision participation after completion. At this stage metadata normalization
was scoped to complete motion programs; nonstored empty surfaces are now also
supported as documented below, while singleton-script gates remain unchanged.
M15/1 trans02/trans03 were deferred until their omitted task-16
rotation fields could be verified against native parsing, as detailed below.

Floating active setter `0x0059ceb0` first calls machine setter `0x005a1990`, which
clears both running task groups. When floating auto-touch and the passed active
flag are nonzero, it invokes virtual touch slot `0x50`. Complete M15/2 `(16,0)`
programs `JPuzzleH_1`, `JPuzzleH_3`, `JPuzzleH_11` now start once on fresh scene
activation. Startup queues the normal two-task clock without advancing it while
paused. Restored running clocks/poses replace that fresh startup; completed
stored programs stay completed instead of replaying on load. Cancellation and
reset clear pending automatic startup. This does not implement task-15 manager
unregister/reset/re-register semantics or enable generic automatic/repeating
machine programs.

Validation at this stage: 27 focused PAL4 tests with original assets and two
engine collision tests passed, with affected all-target checks, release build,
formatting and diff checks. The exact original-asset census was 35 linear/return programs:
26 manual, three automatic linear and six return programs. Regressions cover
disabled/zero-time startup, one activation, running/completed/cancelled save
restoration, original flags, unlimited retriggering and retained visibility.
Original A/B/C callbacks reach all three new manual endpoints and can be invoked
again. A5/B4 completed poses reload unchanged; nonstored C5 returns to its entry
pose. Two B4 movement loops start and clean up without VM or runtime errors.

Live paused-scene startup moves all three H platforms without firing H. Their
saved midpoints and next four 0.1-second frames reproduce exactly after reload;
completed saves remain at the endpoints after further steps. Original H callback
`func7008` also reactivates them. After its reset clears rider ownership, H1
accepts fresh mesh contact and preserves the selected upright rider's actual
offset `(-63.2823,0.0003,22.80097)` through translation. Trans04 carries at
`(40,8,-40)`, completes its return to the exact authored pose and stays visible.
Clipped G7 and the then-unsupported trans02/trans03 were verified unmoved.
The owned game is stopped and reserved slots96/97 removed; user saves1-5 are
verified unchanged.

### Omitted task-16 start-pose components

Native task-16 dispatch `0x005a0443` through `0x005a057a` independently initializes
all six start-position/rotation components to `0.0` before reading each property.
The property-name pointers at `0x008b874c` through `0x008b8760` identify
`PAL4_GOMTask_start_posX/Y/Z` and `PAL4_GOMTask_start_rotX/Y/Z`. A missing field
keeps that zero; it does not inherit the GOB entry's rotation or invalidate the
whole program.

The floating motion parser now applies these defaults only to absent components,
while retaining rejection of nonfinite or incorrectly typed present values.
Non-floating parser eligibility and all other complete-program gates are
unchanged. This enables M15/1 `trans02` and `trans03`, whose task-16 rotation
fields are omitted. Both are silent, nonstored, automatic `(16,0,6)` programs
with a one-second initial delay, one-second travel and a 0.2-second rollback
delay. Their authored disappearance/single-use flags are overridden by the native
floating rules above. At this stage the corpus accepted **37 linear/return programs**:
26 manual, three automatic linear and all eight `(16,0,6)` floating returns.
Clipped G7 and all task-10/controller compound families were still gated.

Validation after rebasing onto remote master `9e44d71a`: 28 focused PAL4 tests
with original assets and two engine collision tests pass. The full ordinary
shared/engine library baselines pass (369 shared and 68 engine tests), together
with affected all-target checks, release build, formatting and diff checks.
Regressions exercise omitted position and rotation defaults, reject invalid
present fields, run repeated complete returns and retain the exact supported
platform census.

Live trans02 moves through `(-4680.1914,169.974,818.66565)` and trans03 through
`(-4585.165,132.9949,1081.1165)`. Each carries a real-mesh-selected leader at
offset `(40,8,-40)`, freezes while paused and returns to its exact visible initial
pose. Saving during movement and reloading restarts both nonstored programs
from their original poses and initial delays, rather than restoring an
unsupported partial rollback cursor. They do not repeat without an authored
repeat request. The rebased renderer also successfully returns a 1258x909 PNG
through frame readback. No VM/runtime errors occur; the owned game and slot96
are removed afterward, and user saves1-5 are verified unchanged.

### Combined translation/yaw return platforms

Native task 10 is **linear XYZ translation plus shortest-arc yaw**, not a curved
spatial path. Dispatcher `0x0059fe2d` through `0x005a012a` reads the literally
misspelled `PAL4_GOMTask_movment_*` properties. Startup `0x005966d0` captures
the object's actual position and Euler rotation, then chooses a yaw delta within
180 degrees. Update `0x005969c0` uses `0x00661bf0` mode 0 for linear position
interpolation and changes only yaw, retaining captured pitch/roll despite the
presence of target X/Z rotation properties. Rollback `0x00596ac0` schedules
the same task toward its captured start position/yaw with the same duration,
before rolling back the preceding task-16 pose.

The first complete silent, nonstored, upright, unclipped `(16,10,6)` subset enabled
M15/1 `trans06` and M15/2 `trans07`, `trans11`, `trans12`, `trans17`. Each leg
captures its actual starting yaw independently; movement preserves current scale
and carries the selected leader around the moving mesh pivot while keeping the
leader upright. Cancellation clears both yaw captures. Initial delay, outbound
travel, rollback delay, return travel and final authored-pose reset retain their
separate native frame gates.

At this stage the original corpus accepted **42 motion programs**: 26 manual linear,
three automatic linear, eight translation-only returns and five combined
translation/yaw returns. Of the 18 original `(16,10,6)` programs, the remaining
13 were still gated: ten use clipping and three have tilted/flipped poses.
Larger task-10 compounds, stored rollback cursors, clipped linear G7 and full
controller lifecycles also remain unsupported.

Validation: 30 focused PAL4 tests with original assets and two engine collision
tests pass, together with affected all-target checks, release build, formatting
and diff checks. Regressions cover yaw wrapping, independently captured starts,
nonuniform scale, pause/cancellation, authored reset and three complete cycles
on each newly supported original program.

Live checks on all five original meshes verify outbound and return rider orbits,
target endpoints, exact pause retention and settlement without an unauthored
repeat. Starting rider offset `(40,8,-40)` rotates by the platform's shortest
yaw delta with errors below 0.03 world units, including `trans11` crossing zero
degrees and `trans17` rotating in the opposite direction. Saving `trans06`
during return and reloading correctly restarts its nonstored initial pose and
1.5-second delay. No VM/runtime errors occur; the owned game and slots96/97 are
removed afterward, and user saves1-5 are verified unchanged.

### Tilted/flipped combined-motion returns

The remaining three unclipped `(16,10,6)` programs now have complete support:
M15/1 `trans10`, M15/2 `trans18` and M15/2 `trans21`. The first has tiny nonzero
pitch/roll, the second has pitch `359.999695` degrees and the third is flipped
with pitch `180.004074` degrees. Do not round these authored values to zero.
At this stage the exact original-asset census was **45 motion programs**: 26 manual
linear, three automatic linear, eight translation-only returns and eight
combined translation/yaw returns. The ten remaining simple `(16,10,6)` programs
use clipping and were still gated, as were larger task-10 compounds, stored
rollback cursors, clipped linear G7 and complete controller lifecycles.

Native startup `0x00596708` through `0x0059673c` copies actual position and all
three Euler components. Update `0x00596a6d` through `0x00596aa6` passes captured
X/Z plus interpolated Y to the object's rotation setter. Therefore a world-up
matrix rotation or projected forward heading is not sufficient for arbitrary
pitch/roll: the Euler yaw changes while the captured X/Z values remain fixed.
On return, newly captured pitch/roll are retained even if they differ from the
outbound capture; the earlier task-16 rollback finally restores the authored pose.

The task-10 runtime now captures full rotation separately for each leg. It removes
scale before decomposing the existing `Rz * Ry * Rx` matrix and selects the
equivalent Euler branch nearest the authored pitch/roll, preserving flipped
orientation and correct yaw travel across 90 degrees. At the Euler pole it
retains the reference roll. Per-frame pose construction keeps captured X/Z,
interpolates only Y and reapplies current scale. Rider transport uses this
task-10 Euler yaw rather than projected heading, so the selected leader rotates
around the moving mesh pivot without inheriting platform pitch/roll. Ordinary
linear platforms and the engine's general Euler helper are unchanged.

Validation: 30 focused PAL4 tests with original assets and two engine collision
tests pass, along with affected all-target checks, release build, formatting and
diff checks. Expanded regressions cover substantial pitch/roll, flipped poses,
90-degree travel, positive/negative zero-degree wrapping, nonuniform scale and
independently changed return-leg rotations. All eight original combined programs
reach their full target matrices and complete three repeatable returns.

Live all three new original meshes carry a leader initially at `(40,8,-40)`.
Outbound, endpoint, return and settled offsets match the authored shortest-yaw
orbit within 0.03 world units; pause holds both poses exactly. `trans10` traverses
74.10186 to 112.13210 degrees, while flipped `trans21` takes the negative arc
from 45.92898 to 354.41348 degrees. Each returns to its exact visible initial
position and does not repeat without a request. Saving `trans21` during return
and reloading restarts its nonstored flipped pose and 1.5-second initial delay.
No VM/runtime errors occur; the owned game and slots96/97 are removed, and user
saves1-5 are verified unchanged.

### Native camera-clipped platforms

Five further complete programs are enabled: M15/2 `trans01`, `trans02`,
`trans03`, `trans04` and `JPuzzleG_7`. The first four are silent, nonstored
combined translation/yaw returns; G7 is a silent manual linear platform.
At this stage the exact original-asset census was **50 motion programs**: 27 manual
linear, three automatic linear, eight translation-only returns and twelve
combined returns. Six clipped M14/3 combined returns still required stored
rollback cursors. Larger compounds and controller lifecycles remain incomplete;
support is never granted to only part of a program.

The native `PAL4-GameObject-object-clip` property is **camera-distance rendering
clipping**, not collision clipping. The reader stores it at object+`0x1a8`.
Registration at `0x0051c48f` calls `0x00662610`, installing atomic callback
`0x00662720`; unregistration calls `0x006628c0`. Distance helper `0x00662840`
transforms the atomic's local bounding-sphere center by its complete world
matrix and measures its Euclidean distance from the camera using the native
square-root lookup. World initialization at `0x005b5417` supplies a 1200-unit
cutoff; the system setting can select 1800 (see below). Retail calls the original
renderer at the cutoff with zero opacity and skips it only **beyond** the
cutoff. In the 50 units on the near side it writes the same byte to all four
material color channels: truncate `(cutoff - distance) * 0.02f32 * 255 + 0.5`
without rounding the intermediate values to binary32. A native replay with
controlled distances and a counted downstream draw verified bytes 255, 127,
and 0 at cutoff minus 50, cutoff minus 25, and cutoff itself, respectively, at
both settings. The callback overwrote two differently tinted materials with
the same grayscale value, and returning nearer than the ramp restored white.
OpenPAL4 uses the byte for all three material RGB channels in the ramp, not
just alpha. The ordinary clipped material is white on the near side and keeps
its original pipeline there. The change is instance-local: texture cutouts,
unclipped siblings and existing model-alpha composition are preserved.
When scripts disable distance optimization, the renderer still draws these
meshes subject to ordinary visibility and frustum checks, retaining their last
material color without sampling the camera distance.
Entity visibility, actual-mesh collision, leader selection and movement remain
independent.

The DFF loader preserves each static atomic's native sphere center. Clipping
registration must happen before scene publication, when render objects do not
yet exist: static meshes retain a pending cutoff and apply it during loading.
Registration rejects unsupported backends, missing sphere metadata and material
programs other than `TexturedNoLight`. Faded materials are private per render
object, preserve alpha-test coverage and never modify cached sibling materials.
Full opacity restores the original material and depth/blend pipeline. Camera
updates precede frame-owned material snapshots in both main and offscreen
rendering, so queued GPU frames retain their own parameter buffers.

Validation: 30 focused PAL4 tests with original assets and five engine tests
pass, along with affected all-target checks and the release build. Regressions
cover deferred loading, disable/re-enable, quantized fading, transformed sphere
centers, material isolation, original-pipeline restoration and queued snapshots.
All twelve original combined programs complete their full matrices and returns.

Live all four new return platforms carry a leader at initial mesh offset
`(40,8,-40)`, maintaining the shortest-yaw orbit within 0.03 world units through
outbound, endpoint, return and settlement. Pause holds both poses; settlement
does not repeat without a request. Saving `trans02` during return and reloading
restarts its nonstored initial pose and 1.5-second delay. G7 is activated by the
original `trans19` examine callback `func7007`, not by examining G7 itself
(it has no examine handler). Its rider, pause, endpoint and manual settlement
also pass.

An earlier OpenPAL4 saved-camera inspection of G7's original `2\C.dff`
observed the then-reversed fade; it was not a retail result. PAL4 does not
implement the PAL5-only camera-control endpoints. Owned validation processes
and slots96/97 were cleaned up without writing user saves1-5 or changing the
pre-existing dirty asset submodule.

### Stored combined-motion returns

M14/3 `trans01`, `trans03`, `trans04`, `trans05`, `trans06` and `trans07` now
support their complete stored `(16,10,6)` programs. This slice brought the
original-asset census to **56 motion programs**: 27 manual linear, three
automatic linear, eight translation-only returns and eighteen combined returns. This completes
all eighteen simple combined-return definitions. The larger M14 `trans02` and
`trans08` programs are covered by the sequential-return slice below; incomplete
controllers and other unsupported task families remain gated.

Saved return state contains the primary/secondary task-group phase, all task
clocks, both captured translation starts, both captured Euler rotations,
pending automatic activation and the exact current mesh matrix. Authored waits
and durations still come from the original program, not from the save. Restore
does not synthesize an outbound phase or reconstruct yaw from a single elapsed
time: a returning platform continues its existing reverse task group. Fresh
startup remains pending, but a settled or cancelled saved program does not
restart merely because its authored auto-touch flag is set. Cancellation clears
both position and rotation captures together.

Restore validates finite poses/captures, task-time bounds, sequential predecessor
completion and phase-required captures before mutating either the runtime or
entity. A missing/invalid cursor is rejected, rather than accepting a partially
restored program. Existing nonstored programs and stored manual linear programs
retain their previous behavior.

Validation: 32 focused PAL4 tests with original assets pass, along with affected
all-target checks and the release build. All six original stored programs
round-trip through persistent-state JSON at every tick, from pre-start automatic
activation through outbound delays/movement, reverse movement, start-pose reset,
cleanup and settlement; resumed matrices and cursors match uninterrupted
execution exactly. Invalid cursor/capture tests verify rejection without mutation.

M14's `3\A.dff` is a different mesh from the M15 platforms: `(40,8,-40)` is
not a valid boarding point. Live checks use its actual-mesh contact at
`(10,14,10)` relative to the GOB pivot, preserving the leader's upright height
and shortest-yaw orbit. Outbound and returning saves retain the rider position
and reproduce the next four simulation frames instead of resetting to the
initial pose or reversing direction. All six platforms pass both saved-leg
checks, endpoints and settled reloads; pause holds both poses. Runtime logs
contain no VM/runtime errors. Owned game/slots96/97 are cleaned up and user
saves1-5 retain their original hashes. The broader compound/controller and
world-route work is still unfinished.

### Sequential floating-platform returns

The initial sequential slice added six complete silent programs, bringing the
original-asset census to **62 motion programs**:

| Scene/block | Platforms | Program | Stored |
| --- | --- | --- | --- |
| M14/3 | `trans02` | `(16,0,0,10,6)` | Yes |
| M14/3 | `trans08` | `(16,0,0,6)` | Yes |
| M15/1 | `trans07` | `(16,0,0,0,6)` | Yes |
| M15/1 | `trans12` | `(16,0,0,0,6)` | No |
| M15/2 | `trans15` | `(16,0,0,0,6)` | No |
| M15/2 | `trans34` | `(16,0,0,6)` | No |

Each leg captures its actual start independently. Native task6 rolls movement
predecessors back in reverse order, returning through every captured waypoint
with each leg's original duration, rather than taking a shortcut from the final
target to the authored initial pose. The final combined leg additionally captures
full Euler rotation and interpolates shortest-arc yaw while preserving pitch,
roll and scale. Fixed flipped/tilted poses remain intact throughout translation.
The shared task-clock helper preserves strict predecessor-relative waits and
separate start/update/finish ticks without adding artificial leg-transition ticks.

Stored state includes both groups' per-leg position/rotation captures, phase,
task clocks, pending automatic activation and exact current pose. Every cursor
is validated before mutation. Restoring a settled or cancelled program does not
rearm automatic startup; nonstored scene reloads retain fresh initial-pose/delay
behavior. Scripts, movement sounds/effects, parallel wait modes, controllers and
larger unsupported programs remain gated as whole programs. In particular,
At this stage M15/2 `trans19` remained gated by its independent examine callback
`func7007`. The independent-examine integration below subsequently enables its
complete movement program without turning examine into a boarding task.

Native floating selection at `0x004290d0` queries visible floating atomics and
their actual mesh geometry, choosing the highest valid floating contact. It
does **not** compare that contact with the static scene floor. The former Rust
nearest-static-floor veto has therefore been removed. A valid higher floating
contact transfers ownership; no-hit does not by itself discard the old owner.
Do not force the rider to stay on the first moving platform through a legitimate
landing handoff.

Validation: 35 focused motion/platform tests with original assets, affected
all-target checks, release build, formatting and diff checks pass. All six
sequences reach every forward/reverse waypoint; stored cursors JSON-round-trip
at every simulation tick and reject malformed state without mutation. A focused
actual-mesh regression verifies that a nearer static floor cannot veto floating
boarding or leader transport.

Final-build live checks cover all six routes, pause, full outbound/return
waypoints and settlement. M14 `trans02`/`trans08` and flipped M15 `trans07` save
and resume both moving directions with identical next-frame rider trajectories,
then retain settled state after reload. Tilted M15 `trans34` carries the upright
leader through both elevated legs and their reverse path. All three nonstored
programs reload their original pose and startup delay.

M15 `trans12` hands the leader onto overlapping E-puzzle geometry near E8;
`trans15` similarly lands in the G-puzzle region. The leader remains on the
landing while the transport returns. The exact receiving G atomic has not been
identified: G9/G5/G1 are nearby, and region-level live evidence must not be
reported as proof of a particular mesh. Final runtime logs have no runtime/VM
faults; owned game/temporary slots96/97 are cleaned up and user saves1-5 are
unchanged. Controllers, scripted/parallel compounds, navigation and wider
world routes remain unfinished.

### Bounded party grounding and static/floating handoff

The floating-only query at `0x004290d0` is distinct from the movement
support selector at `0x00428980`. Running the original selector with
controlled mesh hits showed that it samples static floor first, replaces
that candidate only for a strictly higher floating hit, and retains the
old navigation owner when handoff validation rejects the new one. The
static and floating handoff validators (`0x00428c30`, `0x00428fd0`) reject
a vertical difference greater than 10 units, comparing the absolute
difference before rounding it to `f32`. Both accept an actor at Y 0 and
support at Y 10, but reject an actor at Y `-2^-22` with the same support.
This supersedes the earlier runtime rule that granted riding contact
independently of a higher static floor; the floating-only subroutine itself
still does not sample static floor.

The original movement path (`0x0042739d`, `0x0042759c`–`0x00427602`) uses
separate upward and downward limits of 0.35 and 0.53 times the active actor's
clump diameter. Static floor (`0x005ff200`) and floating floor (`0x00428ea0`)
both query a finite vertical segment. Yaobow now uses these limits and shares
floor-versus-deck selection between movement and platform carry. General
script and camera rays still see walls, floor, and dynamic colliders. Camera
follow uses the accepted position rather than the attempted step.

### Static wall response during manual movement

The original registers `_wall` atomics separately from `_floor`
(`0x005fe3f0`, callback `0x005fed00`). Manual movement resolves displacement
before querying support (`0x00427553`–`0x00427602`). In the `_wall` stage
(`0x005fe640`), the lower probe's original movement segment can cancel the
entire step. Otherwise the routine tests two spheres at the proposed body
positions. At default settings their radius is 18 and their centers are
0.375 and 0.625 times the actor's clump diameter above its origin
(`0x004273bf`–`0x00427439`, default at `0x00423338`). The triangle callback
uses the nearest plane projection inside the face, or the nearest edge point
otherwise; the response pushes along the separating vector by the overlap
depth (`0x005fee90`, `0x005ff090`). Separation runs upper probe first
(`0x005fe766`), then lower (`0x005fe787`). After overlap response, the
upper probe rechecks the corrected direction for 1.5 radii (`0x005fe7c2`)
and cancels the step on a hit. A probe centered exactly on a face still
reports contact. Its zero-length separation direction contributes zero
to the accumulated direction without discarding earlier contributions
(`0x00694260`, `0x005ff158`–`0x005ff1e5`).

Yaobow applies this stage to authored static walls, before bounded grounding,
without changing input or the shared script/camera caster. Original EVF
collision registration (`0x0051b410`, `0x005fe430`) places event atomics in
the later `0x005fe8f0` stage, which can dispatch a callback
(`0x005fea74`, `0x005feaee`) before grounding. The dispatcher checks the
scan-stop flag at `0x00428e65`–`0x00428e73`, not the wall routine's return
value. The direct lower-probe hit sets that flag (`0x005fe89f`–`0x005fe8c6`);
sphere separation and the follow-up upper-probe hit do not, even when
they zero the displacement. OpenPAL4 likewise passes the resolved
displacement to the EVF scan unless the direct hit stops it. The first list
registers `*_intri.dff` atomics (`0x00518ac5`–`0x00518b20`); no such members
were found in the surveyed retail PALWorld and scene packages, so OpenPAL4
does not add a speculative collision stage for them. The original EVF registration
(`0x0051b43b`–`0x0051b47d`) skips class 5 entirely for movement collision.
OpenPAL4 excludes class 5 from passive movement triggers: crossing
M08/2's `ctrl01` and `ctrl02` volumes must not invoke their callbacks
through this path. This does not change GOB interaction or explicit script
dispatch.

The floor selector (`0x00428980`) also selects the active collision
instance, and the next horizontal dispatch uses it (`0x00428930`).
The main instance receives the static wall mesh at `0x00518d39` and
EVF classes 0–3. The floating instance receives class 0 separately
(`0x0051b489`–`0x0051b4a7`), but not the static wall mesh or classes 1–3.
OpenPAL4 uses that subset while the leader owns floating support;
dismount restores the main collision set. Leap movement also calls the
active-instance dispatcher (`0x004229de`), then reselects support for
the next step (`0x00422a66`). A leap keeps the registry associated with
its selected support without receiving platform carry. Camera collision
is unaffected.

The retail factory table (`0x005b63f0`) distinguishes ordinary EVFs:

- **Class 0** registers a solid atomic (`0x005a84a0`, vtable `0x0084a338`).
  Its contact callback is a no-op, even when the record has a function name.
  A hit along the original proposed segment from the lower body probe
  cancels movement and stops the scan (`0x005fe9df`–`0x005fea01`,
  `0x005feb47`). The start and end are copied from the second sphere
  argument and the original displacement (`0x005fe906`–`0x005fe985`);
  the walking caller supplies that sphere at `0x008e1244`. Otherwise,
  the upper body sphere separates the step before the lower sphere
  (`0x005fea23`, `0x005fea4d`), which sees the corrected displacement.
  The registration callback `0x0051b410` adds this class to both the
  main and floating instances; the visibility removal callback at
  `0x0051b4c0` likewise unlinks it from both. Classes 1–3 are added and
  removed only in the main instance. Class 4 branches to the dedicated
  camera registry in both callbacks before either movement instance is
  reached.
- **Class 1** registers a non-blocking script atomic (`0x005a8fa0`).
  Contact is a proposed body sphere or the downward segment from the
  pre-step lower sphere. The callback (`0x005a8dd0`) receives the
  previous-contact flag, attempts to start the scene script only on entry,
  and sets the scan-stop flag on successful startup. Leaving clears the
  contact bit; it does not dispatch another script.
- **Class 2** uses a separate contact/exit pair (`0x005a85a0`, `0x005a85c0`).
  Both call the player controller's `0x00422e30`: contact writes 0 to
  the leap-controller field at `+0x80`; exit writes 1. When the
  controller's `+0x70` field is clear, contact projects the actor origin
  plus the actor's `+0xf4` height offset and another 20 world units
  (`0x00422e7b`–`0x00422e87`). It sends the resulting point through the
  active camera and UI coordinate conversion to `show_jump_hint(true, point)`.
  Exit hides the hint. The actor dispatcher (`0x00424b41`–`0x00424b65`) calls the
  leap controller's `0x00422f70` query and attempts its update only when
  the query returns zero. Controlled execution confirms that contact
  admits the attempt, and that either `+0x78` or `+0x84` also admits it
  after leaving the zone. `giAlwaysJump` (`0x005d49f0`) writes its low
  argument byte to the current leader's `+0x110`, which is leap-subobject
  `+0x84`; it does not write the volume-contact field. Admission does not
  launch a jump: the controller
  has a separate input/preview branch and tests landing ground with
  100-unit rise/drop bounds at `0x004225eb` before the takeoff branch
  records its origin. The airborne fall branch prepares the current
  scene's `danger` script (`0x00422bd2`–`0x00422c73`), which M03,
  M10, and M14 ship. M03/1's `leaping_area0` is a fixture. The volume
  itself is not a script trigger.

OpenPAL4 registers class-2 atomic geometry in the same ordered movement
scan as classes 0, 1, and 3. Contact and exit update the selected leader's
leap-volume latch without blocking movement or queuing a scene callback.
Removing a volume does not synthesize exit. The state is exposed as
`leap_zone_contact` for contact replays; it does not report whether the
leader has taken off.

On class-2 exit, `0x00422f19` closes the meter and removes its world
marker but does not clear the prepared-release flag at `+0x74` or the
selected tier at `+0x50/+0x54`. The tier-selection block also skips
resampling when the meter is hidden. OpenPAL4 keeps that preparation
separate from the visible charge, so an outside release cannot launch
unless admission is restored while the input pulse is still live.

In a live M03/1 replay the latch was clear at `(1576,-23,2400)`,
set at `(1576,-23,2205)` and `(1579,-22,2203)`, and cleared on return
to the outside point. No scene script started. This isolates contact
and exit, not the airborne trajectory.

#### Retail leap input and flight

The jump input comes from Space, not a separate action binding. The native
key table (`0x008a2788`) contains `VK_SPACE` at index 4. The scanner
(`0x004080b0`, `0x00407fa0`) uses a 16-byte record starting at input
`+0x1878`, placing Space's press state, retained pulse and held-frame count
at `+0x18b8`, `+0x18c0` and `+0x18c4`. Preview requires a positive held
count and a nonzero low nibble of the press state (`0x0042250f`).
Release requires zero held count, a retained pulse and the previously
set preview flag (`0x004226c8`). The pulse is not a one-frame key-up
event: controlled execution of `0x00407fa0` preserved it at exactly
100 ms after the first up sample and cleared it at 101 ms.
OpenPAL4 samples Space before field-step admission and retains the
release using the input clock, independent of paused gameplay time.
An expired pulse cannot launch a prepared leap: in M03/1, releasing
while paused and waiting 750 ms left the leader at the recorded
position on resumption. A fresh held/released Space launched normally.

The preview opens the charge widget at zero. The field actor update reads
the current widget value before the UI tick advances it by `0.4 * dt`
(`0x0058e13f`, `0x0058e155`, `0x004bea7a`, `0x004b4f20`). The widget
resets to zero, without retaining overshoot, only when its new value
exceeds `1.0`. Controlled execution of the retail selector
(`0x00422464`–`0x0042250f`) produced:

| Charge | Range | Height parameter |
| --- | ---: | ---: |
| Strictly between `0.5` and `0.8` | 160 | 15 |
| Strictly between `0.8` and `1.0` | 240 | 20 |
| Otherwise, including exactly `0.5`, `0.8`, and `1.0` | 100 | 15 |

Preview accepts the first ground result from the static/floating query
(`0x00428ad0`); release queries only the current support implementation
(`0x00428a90`). The floating implementation enumerates the registered
decks (`0x00428ea0`); the release destination need not lie on the deck
that launched the actor. Both use 100-unit rise/drop bounds. Missing release ground
or a result higher than the launch position by more than the selected
height parameter enables the static-wall stage; neither cancels launch.
The airborne sweep goes through the normal ordered dispatcher
(`0x00428930` → `0x00428e10`), with the first atomic and EVF stages
enabled. The static-wall stage is also re-enabled once horizontal
distance from the launch origin exceeds the selected range
(`0x00422994`–`0x00422a03`), subject to the existing shared bypass.

Flight replaces the walking probe origins with the cached world-space clump
sphere center. Native `0x00665967`–`0x00665979` transforms the local sphere by
the current actor root matrix. The two flight probes then use radius 18 and
world Y offsets of `-0.35` and `+0.25` times the local clump radius, not the
diameter (`0x004228b5`–`0x00422960`). Controlled execution with center
`(100, 200, 300)` and local radius 40 produced lower and upper probe heights
186 and 210. The initial static and class-0 segments still start at the lower
probe. Collision correction does not change the integrated vertical step.
OpenPAL4 uses the actor's current root transform for these probes, so a
placement earlier in the same tick is visible before transform publication.

Takeoff initializes `C06_1` and a trajectory with gravity 588. A controlled
retail launch with range 100, height parameter 15 and a level endpoint
produced horizontal speed 110.680 and vertical speed 265.631; the first
0.05-second step displaced the actor by 5.534 horizontally and 13.282
vertically. The integrator (`0x005fabf0`) uses the old velocity for
displacement, then subtracts gravity times delta from vertical velocity.
It marks descent when that new velocity is zero or below.

Airborne support selection (`0x00428980`) allows a rise of `0.35 × actor
diameter` and a drop of 2000, without the walk handoff-height check. The
separate landing sweep intersects only the selected support along the
old-to-new position segment and snaps to that hit
(`0x00422cd2`–`0x00422d33`), starting `C06_2`. The descending failure check
compares the current position with the last ascending position and enters
the `danger` branch beyond 600
units of displacement. The script reset (`0x00422f90`) restores the
recorded origin, selects `C01`, and clears the active/preview/in-flight
flags without writing either the volume-contact or override flag.
These are controlled routine and disassembly observations, not an
end-to-end retail jump replay.

OpenPAL4 admits Space charge through the leader's class-2 contact latch
or `giAlwaysJump`. Release starts `C06_1`; airborne steps use the field
clock, keep vertical displacement separate from horizontal collision
response, and leave ordinary platform carry until landing. A descending
support hit starts `C06_2` before locomotion resumes. A failed jump
queues `danger` on the next field executor tick; the script can reset the
leader to the launch point with `giResetPlayerToJumpStart`.

An OpenPAL4 fixed-step replay on the shipped M03/1 `leaping_area0`
matched the retail short leap's first 0.05-second displacement on a
clear path: 5.534 forward and 13.282 up. The descending segment landed
105.515 units forward on the authored floor at the launch height. A
second approach over unsupported terrain started M03's original `danger`
script, which restored the exact recorded origin through the reset hook.

The exploration HUD uses `portrait.xml`'s 56×42 `ImgJumpHint`, cycling
the three `tiaoyuetishi` frames at the shipped 0.2/0.2/0.4-second
intervals. Retail adds the leader's cached clump-local maximum Y
(`0x00666cf0` → `0x00666e20` → `0x006a52f0`) and another 20 world
units to the origin before projecting and setting the widget position
(`0x00422e7b`–`0x00422eed`, `0x00478aa0`). OpenPAL4 uses the loaded
actor's cached local mesh bounds for that maximum. The prompt requires
class-2 contact, not merely `giAlwaysJump`, and can remain visible during
charge. The charge widget uses `JumpHintWindow.xml`: the black cover's
left edge advances with charge while its right edge stays fixed
(`0x004b4f70`). Both are hidden outside the exploration HUD.
An OpenPAL4 M03/1 screenshot replay matched the hint against its
shipped sprites, saw the bar fill from the left during a held Space,
and found no hint in flight, in the role menu, or after leaving class-2
contact.

The world marker is separate from the HUD: retail initializes
`ACTCTRL-JDumy` (`0x004221d0`–`0x00422250`). A valid preview ground
result supplies the clump's position and advances its yaw by
`200 × dt` degrees (`0x004225eb`–`0x00422695`, `0x00665800`,
`0x00665990`); a miss removes it. The marker's loader enables the
companion `.eff` path (`0x00665287`–`0x00665294`, `0x00666960`).
The shipped `palobject.cpk` includes `JDumy.dff`, `jg.png`, and
`JDumy_jg.eff`; the latter enables the material setup at `0x00666bcb`
and references `MatFX\ReflectionTexture\008.png`. OpenPAL4 places and
rotates the shipped `JDumy` mesh using the first valid static/floating
hit within 100 units vertically. It renders the DFF's base material,
not the retail companion reflection effect.

The marker companion's eight little-endian words include the reflection
enable flag at byte 8 and a `0.5` scalar at byte 20, both forwarded by
the retail loader. The 64×64 RGB reflection texture is separate from the
128×256 RGB base texture. The setup installs an atomic pipeline
(`0x0066c840` → `0x007a63f0`) and writes material state into the plugin
registered as `0x133` (`0x007a5d20`), not standard DFF MatFX `0x120`.
The renderer uploads the scalar in pixel constant `c1.w` and binds
reflection at sampler 3 (`0x007a6efc`–`0x007a6fbf`). The marker's
combine flag selects the multiply-after-add variant: the shader adds
the normal-projected reflection, scaled by the authored gain, to the
lit color before multiplying by the diffuse texture. If the external
normal map is unavailable, the material setup can generate the normal
input from the diffuse texture (`0x0066c7cf` → `0x0066c300`). JDumy's
first companion string names `MatFX\NorTexture\创建自身NormalMap`
("create own normal map"). The shipped archive resolves that path
neither extensionless nor with `.dds`, `.png`, `.tga`, or `.bmp`; it
does resolve the companion's separate `ReflectionTexture\008.png`.
This is evidence for the diffuse-generated path, not a live material
capture. The fallback reads the mean of each diffuse pixel's RGB channels and scales
it by `20 × strength` before comparing neighboring heights (`0x007d73e5`,
`0x007d7497`–`0x007d75e9`). It clamps the image edges when either texture
address mode is clamp, otherwise it wraps both axes. The mip loop
halves the strength per level (`0x0066c6b4`). In a controlled run of
`0x007d73b0` with raster allocation and reciprocal square root supplied
by the harness, a flat 4×4 image produced BGRA `(128,128,255,255)`.
At unit strength a 40-value-per-pixel ramp produced interior values
`(6,128,166,255)` horizontally and `(128,6,166,255)` vertically. A
right-ramp corner differed between clamp `(52,128,230,255)` and wrap
`(140,128,254,255)`. These samples establish channel direction and
edge behavior for the fallback. The reflection vertex basis still needs
verification.

OpenPAL4 uses the atomic's transformed triangles for classes 0 and 1.
They scan in registration order with class 3. In retail, the class-1
callback checks the active registry for a duplicate current-scene key
(`0x007dc8f0`). It prepares a script context (`0x007dc602`–`0x007dc680`)
and registers it (`0x007dc8ce`–`0x007dc8e4`) without executing the
callback's bytecode on the collision stack. A missing function or failed
prepare does not stop the movement scan.

The normal retail field update calls the executor at `0x0058e0e4` before
the field manager at `0x0058e13f`. That manager calls `palPlayerManager`
at `0x0051993a`–`0x00519941`, which updates its actors at `0x00440d33`.
A callback prepared by that movement pass cannot run in the field's
already completed executor tick; it becomes eligible on the next one.

OpenPAL4 queues valid movement entries for the next field executor tick,
even when another script is active. A matching passive `scene[function]`
key remains reserved until the executor removes its context. Rejected
duplicates still latch contact and let collision scanning continue;
a distinct entry runs ahead of the older context without replacing its
operand stack or continuation. These event contexts can finish across a
block transition, unlike outgoing GOB and periodic tasks. Removing an EVF
does not undo a callback already admitted during collision.

Missing functions are excluded from passive registration, so they cannot
suppress a later collision response. The Q05/N06 fixture checks contact,
no repeat while touching, re-entry, visibility reset, and an overlapping
missing callback. A separate overlap regression checks rejection of an
active key and admission of a distinct callback later in the scan.

EVF clump boundaries are now computed from the nested RenderWare chunk
headers. Atomic plugin headers are serialized, but their declared payloads
are omitted. The surveyed loose retail set contains 287 EVFs with 16, 24,
28, or 44 omitted bytes per clump. Assuming 44 bytes for every record
misaligned later events and dropped the entire volume list in Q05/N06,
Q03/SN07, Q02/N08a, and Q13/N041.

`giEventVolumeVisible` (`0x005d57c0`) looks up the current event by exact,
case-sensitive name. False removes its collision registration; true removes
and re-adds it at the tail. OpenPAL4 applies that to the supported movement
triggers and class-3 bypass volumes, and toggles class-4 collision on the
camera-only path. Class 5 does not enter any of those registries. Removing a
class-3 volume does not dispatch its exit callback or clear the shared bypass
flag; the original collision list removal simply unlinks the registration
(`0x005fee40`).
With planar geometry results supplied to the original x86 routine, direct
crossing and the follow-up hit both cancel the step, while a glancing
`(12, 0, 20)` step resolves to `(6, 0, 20)` from 24 units off the wall.

#### Platform-seam wall bypass

The second word after an EVF entry's name selects its event class. The
original registers class 3 with factory `0x005a8540` (`0x005b643c`).
These non-blocking polygons include M17/2's `ignwall01`–`ignwall04`, at
the docks of `trans01` and `trans02`. Their contact callback sets the
navigation wall-bypass flag; a previously contacted polygon clears it on
exit (`0x005a8500`, `0x005a8520`). The flag is read before the wall pass
(`0x00428930`), so entering or exiting changes the *next* movement step.
It affects only the static wall pass, not grounding or support selection.

Yaobow uses the authored polygon and native class-3 probes: the two
body spheres at the proposed pose, then a downward segment of 2.5 probe
radii from the current lower sphere center (`0x005fea31`–`0x005feb1e`).
Contact and exit are processed in event order, even when the subsequent
ground query rejects the proposed pose. These regions do not dispatch
script functions. Being a platform rider alone does not bypass walls.

In a live M17/2 replay, the leader walked from the near dock at Z `-535`
onto `trans01` at Y `1.193`, matched the deck's displacement once input
settled, and walked off onto the far dock at Z `539.03`, Y `0.014`.
The far landing used 10 ms steps near the seam. A separate 50 ms replay
stopped at the ordinary wall clearance (Z `519.46`), so the verified
transfer does not establish parity for coarse steps.

At that clearance, a controlled retail dispatch with a planar wall stub
zeros a 10-unit step but still calls the EVF stage. A direct crossing
from Z `532` instead skips that stage when the wall pass is enabled.
The original-asset OpenPAL4 fixture reproduces the clearance response:
the authored class-3 volume arms bypass during the stopped step, then
the next step receives its full displacement. With `trans01` frozen at
Z `435`, a rider at Z `532` finds no support at Z `534` but lands on
static floor at Z `542`. These fixed-pose checks isolate dispatch and
support sampling; they do not replay retail moving-deck timing.

An isolated native walking-tail replay (`0x00427553`–`0x00427602`) used
the same Z `532` origin and supplied the collision and support callbacks
as controlled inputs. The real dispatcher applies deck-registry movement
first, then samples static and floating at the collision-resolved point.
At Z `534` with no candidate, or at Z `542` with a rejected static
handoff, it finalizes and re-queries the old deck registry without
publishing a position when that final query misses. If static accepts
the handoff, the deck exit and static enter callbacks run before the
final static query and actor-position publication. The shipped-asset port
fixture also checks that the unsupported Z `534` proposal leaves static
walls disabled for a rider, whereas the next collision check after the
accepted landing and rider refresh uses the main registry. These checks do
not supply the original moving deck's per-tick geometry or contact state.

The live OpenPAL4 build at `e4be1323` completed both full crossings with
fixed 10 ms and 50 ms simulation steps. Both started player 0 at
`(0, 0.01, -535)` with `trans01` at `(-4.782, -8.986, -435.092)`.
The same input rule boarded toward +Z, released input for the ride,
then resumed toward +Z at the first quarter-second sample with deck Z
at least `250`. The two runs reached that sample at different deck poses.
During a half-second ride sample with no input, player and deck each advanced
about `87.65` units in Z at both rates.

| Fixed step | Boarding Z | First far-approach deck Z | Last carry-only player/deck Z | Static landing player/deck Z |
|---|---:|---:|---:|---:|
| 10 ms | -523.13 | 252.07 | 529.03 / 432.63 | 537.62 / 434.38 |
| 50 ms | -522.85 | 292.39 | 527.66 / 432.63 | 548.27 / 441.39 |

With input held on the far approach, translation consisted of deck carry only:
97 consecutive sampled steps at 10 ms, 11 at 50 ms. Forward progress resumed
at static floor height (`~0.014`) and continued past Z `570` in both runs.
Neither replay reproduced the historical sustained stop at Z `519.46`.
The position trace cannot identify whether a carry-only frame rejected the
attempted step at collision or during support selection.

An isolated native composition used those last carry-only Z samples and
the following deck Z samples at 10 and 50 ms. It ran the FLOAT update
from `0x0059c430` through the carry translation call, then the walking
tail from `0x00427553`. The supplied machine callback advanced the deck
to the recorded Z, the rider callback applied the calculated delta, and
the walking tail received a forward request at a controlled 200 units/s
(2 or 10 units per tick). This matches the sampled deltas and direction,
not the original input history or the actor controller's speed state.
At both deltas, forcing zero collision displacement with a deck hit
and allowing displacement but forcing a support miss produced the same
carry-only position (Z `530.78003` or `536.41998`, Y `1.193`). The
former published a walking pose; the latter published none. Supplying
an accepted static hit instead changed the support registry and grounded
at Y `0.014`. These are controlled callback outcomes: the replay did
not run the authored machine clocks, actual BSP/EVF and FLOAT queries,
or a full retail input-to-motion sequence. In particular it does not
show that the floating registry has a static wall or that the original
stopped for either imposed reason.

The missing comparison is a retail M17/2 frame record at both deltas,
from an existing capture or a composed offline replay. Start with
the same leader, deck pose and motion leg, and input edges; match the deck
phase at approach rather than just elapsed time. Per simulation frame,
capture input and delta, the deck's pre/post transform, and the rider's
pre-carry, post-carry, proposed, collision-resolved, and grounded positions.
At the lip, also record the selected collision registry, wall-stage stop
result, EVF bypass flag before/after dispatch, and selected ground owner
and height. Continue past the first accepted static step or record the
input and deck motion through any stop and recovery. The installed retail
builds did not reach gameplay: Windows recorded `0xc0000005` for
`pal4.exe` and `0xc0000096` in `PAL4P.DLL` for `PAL4_ori.exe`;
`PAL42.exe` had no game window during the 35-second startup observation.
The installed logs and existing captures contain no matched retail M17/2
frame trace. An existing trace with those fields or an isolated replay
that runs the retail machine, controller and original geometry together
is needed to distinguish a retail collision stop from a support miss.

For an offline composition, the installed assets include M17/2's
`GameObjs.gob`, `2_floor.dff`, `2_wall.dff` and `2.evf`. They are not a
snapshot of the retail objects consumed by these entry points:

- The machine update calls the authored forward/rollback group at machine
  `+0x258`/`+0x268` through `0x005ec0b0`. The replay still needs the task
  objects initialized from `trans01`, including predecessor clocks and
  captured starts. A sampled pose and delta do not specify that state.
- The walking tail at `0x00427553` starts with a direction and a stride
  already on the stack. The pre-tail path also derives probe dimensions
  from the actor clump via `0x00443790` and reads the current controller
  at `0x00423190`.
  The available 10/50 ms captures are from the port, not a reconstruction
  of the retail controller's state through the board, release and resume
  edges.
- The static floor query at `0x005ff200` uses its world at `+0x34`; the
  atomic traversal at `0x006b6020` walks an intrusive list, not the DFF
  stream. The floating query at `0x00428ea0` instead reads its platform
  collection/query state at `+0x70`/`+0x74` and tests the live transformed
  atomic. The wall/EVF dispatcher at `0x00428e10` likewise needs the
  populated movement registries and their prior contact state. The missing
  adapter is a native-format scene/atomic initialization for these calls.
  Using OpenPAL4's queries would test the shipped geometry but would not
  establish the retail collision result.

The existing headless `original_m17_far_landing_step_boundary` fixture
still verifies the real assets against the port at the fixed deck pose.
There is no composed retail contact result from this follow-up.

### Mixed-yaw and longer sequential paths

The sequential runner now accepts multiple combined-motion legs, combined legs
followed by linear legs, and longer complete silent paths. Seven additional
original programs bring the exact supported census to **69 motion programs**:

| Scene/block | Platform | Program | Stored |
| --- | --- | --- | --- |
| M15/1 | `trans01` | `(16,10,10,0,10,0,6)` | Yes |
| M15/1 | `trans05` | `(16,10,10,6)` | No |
| M15/1 | `trans09` | `(16,0,10,0,6)` | No |
| M15/1 | `trans11` | `(16,0,0,0,0,0,0,10,10,6)` | No |
| M15/2 | `trans14` | `(16,10,10,10,10,10,6)` | No |
| M15/2 | `trans16` | `(16,0,0,0,0,10,6)` | No |
| M15/2 | `trans20` | `(16,0,10,10,6)` | No |

This removes the former two/three-movement and final-combined-leg restrictions,
without changing the verified task-clock or rollback scheduler. Every combined
leg captures its own actual XYZ and full Euler start, uses shortest-arc yaw and
preserves captured pitch/roll and current scale. Subsequent linear legs retain
the preceding leg's rotation. Reverse motion restores each individual captured
start in reverse order, including each intermediate yaw, rather than treating
the whole path as one yaw interpolation.

Stored `trans01` retains all five movements' captures and both groups' clocks,
including all three combined legs. Snapshot validation remains sized to the
actual program; no authored duration or wait is read from the save. Scripts,
parallel waits, movement sounds/effects, independent examine handlers and
controller/task15 lifecycles remain excluded as complete-program gates.

Original-asset tests now cover all thirteen sequential programs. They check
every forward/reverse waypoint's position and yaw, JSON round-trip and resume
the exact matrix/cursor at every tick, and retain cancellation/settlement and
invalid-state rejection. Mutated script-task, parallel-wait and sounded movement
variants remain rejected rather than partially enabling a path. All 35 focused
motion/platform tests and affected all-target checks pass.

`trans05` has no task16 start-rotation fields: extra movement-rotation fields on
that task do not substitute for them. Native omitted-component defaults remain
zero, and the path starts/returns at yaw0 rather than the unrelated movement
target yaw28.16756.

Final-release live checks pass for all seven routes using actual-mesh boarding
at `(40,8,-40)`, validating the leader's upright height and yaw orbit on every
simulation step and every forward/reverse waypoint. `trans11` completes all
eight movement legs, including its long ascent and both final yaw changes;
`trans14` completes five consecutive combined legs and their individual yaw
returns. No landing handoff was needed for these tested contacts.

Stored `trans01` saves and resumes during each of its three combined legs in
both directions; all six reloads reproduce the next three rider/platform frames.
Pause holds both positions, and settled reload does not restart the program.
All six nonstored routes reload their original pose with fresh startup state.
The release build, formatting and whitespace checks pass. Runtime logs have no
runtime/VM faults; the owned game, listener and temporary slots96/97 are cleaned
up, and user saves1-5 match their pre-validation hashes. Independent examine
integration (`trans19`), scripted/parallel compounds, controllers and navigation
remain unfinished.

### Moving platforms with independent examine callbacks

M15/2 `trans19` now supports its complete `(16,0,10,6)` movement program,
bringing the original supported motion census to **70**. Its authored
`research_function=func7007` is distinct from the task list. Boarding its
touch-type-1 mesh does not invoke that function or restart automatic movement.
Examine continues through the existing story-script/proximity interaction path,
while the movement group advances independently.

The sequential parser accepts a well-formed independent examine name, but scene
finalization enables dynamic collision and motion only when that function is
present in the scene module. A missing callback leaves the whole floating
program disabled rather than running just its movement. Empty/static and
boarding-script platform eligibility is unchanged; task2 within a larger motion
list, controllers, inventory conditions and parallel waits remain gated.

The original `func7007` bytecode locks the player, launches jigsaw6, tests the
result, hides `ctrlG_2`, plays the `viewG` camera sequence and touches
`JPuzzleG_2`, `JPuzzleG_4`, `JPuzzleG_7` and `JPuzzleG_8`, then restores camera
control and unlocks the player. It does not issue `giGOBReset` or
`giGOBMovment` for `trans19`. This integration does **not** implement the
jigsaw game: existing `giStartJigsawGame` is still a no-op and
`giGetPuzzleGameResult` still reports success. The callback and linked-platform
route are verified under that existing fallback, not as native puzzle parity.
Smooth object blends and special-camera parity likewise remain separate work.

Validation: 36 focused original-asset motion/platform tests pass, including all
fourteen sequential programs' every-tick cursor/matrix restore and forward/
reverse position/yaw waypoints. The new callback test verifies availability and
missing-function rejection, and confirms that this is not a singleton boarding
script. Affected all-target checks and release build pass.

Final-release live `trans19` traverses both legs and both reverse waypoints with
actual-mesh leader contact at `(40,8,-40)`, retaining upright height and shortest
yaw orbit. Nonstored reload restores the original pose/startup state. Named and
physical-F examine during outbound travel both execute the original `func7007`,
hide the controller and move G7; `trans19` continues and settles at its original
pose without restarting. Physical F is injected on a running simulation frame:
paused render-only frames clear input press edges before a later time-step.
The callback's four camera runs and five-second wait require more than fourteen
seconds of simulation to settle; validation retains those waits.

Runtime logs contain no runtime/VM faults. The owned validation game, listener
and slots96/97 are cleaned up, and user saves1-5 remain unchanged. Floating
controllers/task15 lifecycle, native navigation/floor refresh, scripted/parallel
compounds, actual puzzle gameplay and wider traversal routes are still unfinished.

### Overlapping floating-contact eligibility

Rider selection now filters visible, registered floating candidates **before**
choosing the highest mesh contact. Previously the unfiltered dynamic-floor
query could choose a hidden or unregistered mesh above a valid platform; the
later rejection then discarded ownership instead of selecting the valid lower
surface. This could interrupt riding around overlapping visibility puzzles.

The engine exposes a filtered dynamic-contact query while retaining the old
unfiltered query and general/script floor casts. PAL4 supplies its own visibility
and registration predicate; disabled colliders retain their existing exclusion.
Static floor still does not veto floating contact. Showing a valid higher
platform permits the existing ownership handoff; hiding or disabling it permits
selection of the valid lower platform. Camera-distance fading does not alter
entity visibility and therefore does not remove a candidate.

Validation: the original-asset mesh regression now includes an unregistered
upper dynamic mesh, hidden upper platform, visible higher-platform handoff,
disable/re-enable and hide transitions, followed by lower-platform leader
transport. An isolated engine overlap test verifies that hidden meshes remain
in the unchanged unfiltered/general/script queries but not in the caller-filtered
query, and that an all-rejecting predicate returns no contact. All 36 focused
PAL4 tests and four engine collision-world tests pass, along with affected
all-target checks, release build, formatting and whitespace checks. No new
live-game validation was run for this contact-query-only correction.

### Nonstored fixed floating stepping stones

Complete nonstored floating entries with no task-list property now retain their
full authored pitch/yaw/roll and scale for collision and riding. The former
upright-only, auto-disappearance and unlimited-research-count gates rejected
24 valid M15 stepping stones. Floating initialization already clears
auto-disappearance and overrides touch-type-1 research counts as established
above; an empty task program has no motion or boarding callback to exhaust.

The nonstored empty-surface census increases from 100 to 124, including all 29
M15 surfaces (five already supported). Newly enabled M15/1 surfaces are B03,
B07, C01/C02/C04/C06, E4/E6/E7 and trans08; M15/2 adds G5, I1/I2/I3/I5/I6/I7/I8/
I10/I11/I12 and trans08/trans09/trans10. These include flipped and substantially
tilted puzzle landings. This does not implement the puzzles that reveal them:
normal entity visibility/enabled state still controls rider eligibility.

This slice requires empty examine metadata, recognized floating flags,
no task-list property, finite position/rotation, positive finite scale, store=0
and clip=0. Stored empty surfaces were deferred until the persistence slice
below. Singleton script programs retain their previous gates; unsupported
controller and compound tasks do not become eligible.

The focused original-asset regression loads all 29 actual M15 DFF meshes through
the PAL4 object-loader configuration, applies their complete GOB transforms,
and verifies mesh boarding, leader transport, unchanged orientation/scale,
repeat contact and hide/disable/re-enable transitions. Initially it also
verified the stored-surface gate; the expanded regression below replaces that
assertion with stored pose/visibility restoration. Malformed poses cannot register.
This is actual-mesh automated coverage, not a live puzzle-route playthrough.
All 37 focused mechanism/platform tests pass (including original-asset tests),
as do affected all-target checks, the release yaobow build, formatting and
whitespace checks. The 70 supported motion programs and 127 singleton boarding
programs are unchanged.

### Stored fixed floating landings

The floating save-descriptor builder `0x0059cf90` is gated by **object-store**,
not an examine callback. Base reader `0x00599622` copies property-name pointer
`0x008b86b4` (`PAL4-GameObject-object-store`) into object offset `0x1a4`.
The builder returns no record if that field is zero. Otherwise its record
contains name, activation at object+`0x184`, position from object+`0xac`,
rotation from object+`0xa0`, and research count at object+`0x198`.
Serialization `0x0059d210` names these fields `valVisible`, `valPosX/Y/Z`,
`valRotX/Y/Z` and the research count.

Restore `0x0059d0b0` accepts record type2 and the same store gate, then calls
the activation setter followed by position and rotation setters and restores
the research count. Floating activation `0x0059ceb0` delegates to machine
activation `0x005a1990`, clears task groups and may auto-start; an empty program
has no task cursor to resume. These descriptors do **not** save scale or an
arbitrary scripting continuation. Empty touch-type-1 programs cannot consume
their normalized unlimited count, so there is no independent count cursor.

All 22 stored empty M15 surfaces are now enabled: block1 A02/A04, B01/B02 and
D3/D4/D5/D6/D7/D8; block2 F3/F4/F7/F8/F9 and H2/H4/H5/H6/H7/H9/H10. With the
previous nonstored slice, all 146 original empty floating entries are eligible,
including all 51 M15 fixed landings. Complete task programs and singleton
boarding scripts retain their existing gates; no controllers are enabled.

Stored fixed surfaces now save visibility/activation, position and complete
Euler rotation under the existing case-insensitive scene/gameplay-block/object
namespace. Restoration rebuilds the saved rotation using authored scale and
applies visibility/enabled state before rider contact. State is captured after
script motion updates, when visibility/position/reset syscalls mutate it, and
explicitly at save time; scene installation restores it before gameplay resumes.
Nonstored entries never acquire these records. Nonfinite saved poses or records
for unsupported/unregistered objects are rejected before mutation.

The original-mesh regression now covers all 51 M15 fixed surfaces. Every stored
entry additionally round-trips full JSON state in both hidden and visible
states and verifies restored pose, collider contact, authored orientation/scale,
and rejection of invalid/unregistered restores. This does not implement native
task15 controller lifecycle or the jigsaw game.

Validation: all 37 focused platform/mechanism tests, affected all-target checks,
the release build, formatting and whitespace checks pass. A final-release live
checker restores all 22 original fixed surfaces with mixed hidden/visible
states, translated positions and changed yaw, saves them, and verifies both
blocks' full rotation/position/activation after reload and subsequent ticks.
The original H scene trigger (`func7008`) and supported H8 motion coexist with
these restored landings and another reload under the existing puzzle-success
fallback. This is not a jigsaw solve or a claim of fixed-landings visibility
changes from that callback: it touches moving H platforms, not the fixed ones.
Owned validation game and slots96/97 are removed; user slots1-5 remain unchanged.

### Forward-only multi-leg floating motion

M15/1 `JPuzzleC03` is the only original floating `(16,0,0)` program. It has
two silent 1.2-second translation legs, manual touch-type1 activation, no
task6, and store=0. The first waypoint is `(113.966095,389.6297,1469.078)`;
the second is `(74.14251,389.6297,1309.9594)`. Its authored flipped rotation
`(180,341.002289,180)` remains intact. The native floating normalization
overrides its authored disappearance/single-use flags.

The sequential runner now distinguishes an explicit rollback task from a
forward-only program. Each leg still captures its own start and uses strict
predecessor-relative delays and separate start/update/finish ticks. Without
task6 the primary group settles at the final waypoint: there is no reverse
group, implicit return or automatic restart. Explicit reset/manual reactivation
remain available. Only complete silent nonstored, nonrepeating manual sequences
are admitted through this new branch; automatic/stored/sounded and controller
variants remain gated rather than receiving guessed lifecycle behavior.

Supported floating motion census is now **71**, with 146 empty surfaces and
127 singleton boarding-script programs unchanged. The original-asset regression
verifies manual startup, both waypoints, unchanged full orientation, busy-start
rejection, pause/disable, settlement, cancellation/reactivation and cursor/pose
round trips at every tick. It rejects an invented Returning cursor for this
forward-only source and still rejects stored/automatic mutations.

All 38 focused tests, affected all-target checks, the release build, formatting
and whitespace checks pass. Final-release live validation invokes original
`ctrlC_2`/`func7003` under the existing puzzle-success fallback and verifies
both C03 waypoints, every-step actual-mesh leader transport, pause, unchanged
visibility, final settlement without return/repetition, and nonstored reload
back at the authored start. Owned game and slots96/97 are removed; original
user saves remain unchanged. Camera/activation-controller compounds and actual
puzzle gameplay are still incomplete.

### Automatic linked-touch FLOAT controller

M17/4 `autoexe` is a complete nonstored, nonrepeating automatic FLOAT program
containing three nonwaiting task17 links to `rotate1`, `rotate2`, `rotate3`.
It now runs in original order using the shared predecessor-relative clocks,
with separate start/update and group-settlement ticks. It stays visible despite
authored disappearance, does not automatically repeat, pauses with simulation,
and starts once again on a fresh nonstored scene load.

Native task17 configuration is `0x00598d50`; startup `0x00598a80` clears its
dispatch flag, and first update `0x00598aa0` calls the target's touch slot
`0x50` once. Nonwaiting completion is set during that update; the authored
`EXPT_TIME=0.1` is not a movement duration or additional wait. Native group
update `0x005ec0b0` checks completion after the update and recognizes group
settlement on a later tick. Machine touch `0x005a1400` rejects an already
running machine before destroying its groups. This is distinct from task15
activation/reset: touching the already automatic rings must not restart them.

Registration/startup require the complete target programs and supported camera
clipping. Missing/unsupported targets prevent the entire source from starting;
waited, stored, repeating, mixed and inventory-conditioned variants stay gated.
Reset cancels pending links without rearming automatic startup. The native
FLOAT mesh uses the existing rigid collider/boarding path when available.
Motion census remains **71**; this controller is not another motion program.

An offline screen of the owned asset index found 351 FLOAT entries. Among
ordered multi-task programs outside the known linear-motion fixture, the
only candidates were M17/4 `autoexe` and the four M14/3 traversal controllers
(`ctrl_flat01`, `ctrl_flat02`, `ctrl_trans02`, `ctrl_trans08`). These already
have bounded implementations; this screen did not identify another FLOAT
camera-controller family to admit. It does not cover linked obstacle
controllers or establish their contact timing.

The broader pure-link controllers are not safe to enable just because task17
is understood: M14/1 `autoLava` and M14/3 `antoLava` target unfinished obstacle
programs with randomized task19 waits, movement effects and task6; M17/1 and
M17/3 `ctrlr` target obstacle launch/effect programs with task22 self-rotation
and rollback. Their complete dependencies, hazards and lifecycle remain gated.

**M14/3 `antoLava` admission:** The original GOB orders its six nonwaiting
task-17 touches as `lava01`, `lava02`, `lava03`, `lava05`, `lava06`, `lava08`.
The six targets reset, wait a sampled 1–2 seconds, rise for 2 seconds,
descend for 2 seconds, wait another sampled 1–2 seconds, then start task 6.
Between rise and descent, `lava03` touches `lava04` and `lava06` touches
`lava07`; those two targets only reset, rise and descend. All 16 authored
movement legs name `H_187` with count `-1`.

Retail task 0 creates the effect with the authored count and attaches it
to the owner (`0x00595280`–`0x005952e6`). The update clamps travel at the
duration, but the attached effect survives leg completion: the scheduler's
completion virtual is a no-op (`0x004de380`). Group disposal calls task
destructors in list order (`0x005ec175`–`0x005ec179`, `0x005ec19e`–`0x005ec1b2`),
and each task-0 destructor smoothly detaches its own effect
(`0x0059506c`–`0x0059507f` → `0x00639b60`). Its return
constructor copies the effect name and count along with the captured start
position and duration (`0x00595437`–`0x00595471`). Task 19's return constructor
copies the sampled duration (`0x0059869e`–`0x005986aa`). For the nested task-17 links
with a predecessor, the rollback routine recurses into that predecessor
when the owner and return group exist (`0x00598b2a`–`0x00598b58`); it
does not issue a second touch on that branch.

OpenPAL4 retains the original task-0 `H_187`/`-1` metadata and uses the field
EFT player for a separate looping root per authored leg and per return leg.
Each started root follows the full obstacle frame, including on hidden
owners. Forward and return groups each keep their roots through leg
completion, then release them at the owner frame captured at group cleanup.
Cancellation also freezes the frame before the particle tail drains. The
original `lava03` fixture drives the movement/cleanup hooks directly and
verifies both overlapping roots, distinct return handles, frozen drain
frames, and retirement of the original EFT's render objects.

The isolated M14 runner now follows the mixed-group scan at `0x005ec0b0`:
startup and update are separate scans, the last finish is recognized on a
later scan, mode 1 requires strictly positive time since the predecessor
finished, task-19 wait expiry is strict, and task-0 movement completion is
inclusive. M14/1 `lava01` authors its final task 6 in mode 2, so the barrier
can start on the same scan that the final wait finishes. For `lava03`,
rollback runs the copied second wait, inverse descent, inverse rise, copied
first wait, reset, then generated cleanup. At cleanup startup, the obstacle
virtual `+0x44` rebuilds the primary group and samples fresh waits
(`0x005970a0` → `0x005a1580` → `0x0059f2e0`; task 19 at `0x005a0902`).
The machine resumes the new primary on the update after it recognizes and
disposes the finished return group (`0x0059f039`–`0x0059f105`). The nested
`lava04` has no rollback and instead settles after its outbound group.

The retail obstacle contact callback runs after the machine has updated
the owner's pose (`0x005a3fd0`–`0x005a407c`). The horizontal radius is
inclusive; the vertical separation must be strictly below the leader's
clump diameter. An isolated execution of the retail callback with a
controlled pose publisher confirmed post-move entry, rejection at exact
vertical equality, and effect dispatch only with positive thrust and no
latch (`0x005a4105`–`0x005a412e`). The moving M14 lava entries author zero
suction and thrust, so their `effType=1` does not dispatch damage through
this callback. The decoded M14/1 and M14/3 EVFs bind only `func2002`,
`func1001`, `func1003`, and `func1005` as script triggers, not a moving-lava
contact handler. The module's `danger` routine is separately reached by the
airborne-fall branch described above. This does not rule out other field
damage paths.

The original `lava03` scan fixture checks both movement legs in each
direction, one outbound `lava04` touch, child and parent group disposal,
cleanup-time reseeding, and contact at the published pose. Both controllers
and their movement targets still fail closed: the isolated fixtures do not
verify native live-scene order across all linked GOBs, the leader, and effect
updates. Admission still needs a matched retail scene trace spanning
controller touch, nested target updates, movement and contact through a
complete outbound/return cycle. Static obstacle contact and the separate
`H_187` wall host are unchanged.

All **44** focused platform/mechanism/scene tests pass, including original
dependencies, ordered dispatch, exact-delay equality, missing-target and
rendering gates, busy/restart/cancellation, reset wiring and existing ring
rotation. Affected checks, release build and formatting pass. Final-release
live validation verifies the original M17/4 startup order, pause before
dispatch, no repetition/disappearance and exactly one startup replay after
save/reload. Owned game and slots96/97 are removed; user saves are unchanged.

### Deterministic automatic timer-script controller

M10/1 `calCtrl` now executes its complete nonstored, repeating `(19,2)`
program: a deterministic 90-second task19 timer followed by the original
nonwaiting `func7005`. Startup, task start/update, predecessor-relative waits,
group recognition and repeat settlement remain separate native ticks.
Simulation pause holds the timer; reset cancels pending work, and a nonstored
scene reload starts a fresh interval rather than resuming saved elapsed time.

Native task19 dispatcher `0x005a0902` samples its duration at construction
using `0x00667630` and the authored minimum/maximum values. Configuration
`0x005988e0` stores duration at `+0x40` and elapsed time at `+0x44`.
Startup is `0x005985f0`; update `0x00598600` adds delta and completes only
when **elapsed > duration**, not at equality. Group update `0x005ec0b0`
recognizes completion separately; machine update `0x0059f000` repeats only
after its task groups settle.

Eligibility is intentionally narrow: active automatic MACHINE objects,
unlimited research count, nonstored repeating two-task programs, equal finite
nonnegative timer bounds, zero expected time, wait mode1, and a nonwaiting
script. Independent callbacks, inventory conditions, disappearance and
unsupported rendering prevent partial enablement. Scene finalization also
checks the complete callback against the implemented string/immediate-mode
and object reset/visibility operations; nested script calls stay gated.

M06/1A `playerRot` fits the timer structure but its original `func7002` needs
unfinished camera/player choreography, so it does not run. Stored M13 timers,
randomized/stored M11 weather and obstacle
timers still require separate complete implementations. Motion census remains
**71**; the M10 timer is a controller, not another traversable platform.

Executing the original M10 callback exposed two string/stack prerequisites.
Its member-call bytecode pushes the value first and `this` last; the callee
must consume **both** words, with the returned reference in the object
register. The following `FREE` receives a separately pushed temporary-slot
address, not a leftover argument. `ALLOC` likewise consumes its destination
address. The VM now follows these conventions without guessing a source from
the object register, including self-assignment and integer concatenation.
`giIMMBegin` also suppresses instruction-level syscall/suspend yields until
`giIMMEnd`, while real blocking continuations still wait. Fresh story and
independent contexts start in normal, non-immediate mode.

All **65** focused VM/platform/mechanism/scene regressions pass, including
execution of the original `func7005`: all 120 names `wine000` through
`wine119`, alternating visible/hidden branches, reset/reveal order, bounded
completion and no operand-stack drift. Affected all-target checks, release
build and formatting pass. Final-release live validation confirms the exact
90-second equality boundary, complete original callback with valid numbered
targets, repeat, pause, fresh nonstored save/reload interval and the M06 camera
gate. The original loop also probes absent numbered objects; those existing
unknown-object warnings remain harmless no-ops, not empty-string corruption.
Owned game and slots96/97 are removed; user saves are unchanged.

### Timed activation flags

M03/3 `calMst` now executes its complete nonstored repeating `(19,15)`
program: a deterministic 90-second timer followed by activation of the
generic `flag` sentinel. Activation is independent of rendering visibility.
The flag starts natively active even though the loader keeps its dummy model
hidden; task15 preserves that hidden state and its current position, rotation
and scale. It cancels pending script interpolation without resetting the pose.

Native task15 startup `0x00592d60` resolves the target name and control.
For nonzero control it unregisters the target (`0x0051c4f0`), invokes its
activation setter, then registers it (`0x0051c430`). Zero control only
unregisters. The task marks itself finished **during startup**, unlike the
nonwaiting script task's first-update completion. Fixed-object setter
`0x00599a70` writes activation at `+0x184` and stops interpolation slots
`+0x1cc`/`+0x1d4` when disabled; it does not reset the transform.
Machine setter `0x005a1990` additionally resets both task groups and may
automatically start them again; FLOAT setter `0x0059ceb0` delegates to it.

Native `giGetVisibleObject` handler `0x005d5fd0` returns activation
`+0x184`, not rendered visibility. `giSetObjectVisible` handler
`0x005d3790` unregisters and, when enabled, activates and registers.
The script getter now reads mutable object activation, also exposed as
`active` beside `visible` in `/v1/scene/objects`. Script activation updates
that state; disappearing rewards and stored fixed-platform restoration keep
it consistent. For supported timer controllers, script activation cancels
the current group and rearms a fresh interval even when already active.

The task15 target gate admits only unrestricted, nonstored generic flags
with no research callback, extra parameters, disappearance or marker.
Targets must have no rendered geometry, or be the specifically hidden,
scripted-clear `gamedata\PALObject\JDumy\JDumy` sentinel. Dummy models can
contain indexed geometry, and render components are populated lazily:
preload eligibility checks indexed static geometry as well as existing
render objects, rather than treating an absent renderer as proof of an
empty model. Ordinary rendered targets, machine/FLOAT activation, control0,
stored/conditional programs and mixed camera/effect/hazard tasks stay gated.
Neither this controller nor the existing combat syscall fallback implements
actual combat gameplay.

All **121** focused PAL4/VM regressions and **4** agent protocol roundtrips
pass, along with affected all-target checks, formatting and the release build.
Final-release live checks confirm strict 90-second equality, original
`func8001` reading and consuming the active hidden flag, callback rearming
midway through the next interval, repeat, pause and a fresh nonstored reload.
Stepping waits for completed frames rather than assuming a fixed wall-clock
FPS. The M10 original timer callback and M06 rejection also pass again.
Owned game and slots96/97 are removed; user saves are unchanged.

### Stored rotation mechanisms

Both M08/1 doors now execute their complete manual `(16,1)` programs.
`door01` rotates from its flipped authored pose to yaw **280.07852 degrees**;
`door02` rotates from zero to **277.96964 degrees**, taking the negative
short arc rather than a nearly complete positive turn. Each rotation lasts
**3 seconds** and consumes its single research count. `ctrl01`'s original
`func7001` starts both through nonwaiting `giGOMTouch`; its other candle and
camera operations retain their existing behavior and limitations.

Native task1 dispatcher `0x0059f72e` reads target X/Y/Z; configuration
`0x00597b20` stores them at `+0x58` and duration at `+0x44`.
Startup `0x00597470` captures the owner's current Euler rotation from
`+0xa0`, clears elapsed time and computes the yaw difference using the
180/360-degree wrap rules. Update `0x00597740` interpolates **only yaw**:
the output retains captured pitch/roll, regardless of target X/Z.
It clamps elapsed time and completes at **elapsed >= duration**.
Rotation updates preserve current position and scale, rather than moving
back to the task16 position or overwriting later scripted placement.

The implementation reuses the existing two-task clocks, task16 startup,
single-use guards, stored pose/cursor path and task-owned audio.
Stored rotation also retains its captured Euler angles; missing or nonfinite
captures are rejected without mutating the destination entity.
The original `door02` sound `WC001`, with sound_time=-1, begins at rotation
startup, survives until group cleanup and resumes under a new owner on reload.
Pause holds motion; reset cancels the pending program and its capture.
Rotating FLOATs, rotation rollback and mixed/parallel programs remain gated.
Floating motion census remains **71**: these doors are non-floating mechanisms.

All **45** focused original-asset motion/platform/scene regressions pass,
along with affected all-target checks, formatting and the release build.
The rotation regression verifies both originals, captured pitch/roll even
after scripted edits, unchanged placement/scale, every-tick JSON restore,
invalid-capture rejection, pause, cancellation and audio ownership.
Final-release live validation executes original `ctrl01`/`func7001`, checks
both saved matrix trajectories, midpoint and completed reloads, pause,
single-use nonretrigger, resumed sound ownership and PNG frame readback.
Owned game and slots96/97 are removed; user saves are unchanged.

### Stored automatic two-leg mechanisms

Q04/Q04H and Q04/Q04HY `MO001` now execute their complete automatic,
repeating `(16,0,0)` programs. Both legs last **1.5 seconds**:
Q04H moves from Y **-305.3508911** to **-306.8508911** and back;
Q04HY moves from **-307.3507996** to **-309.3507996** and back.
The second movement is an explicit forward task, not task6 rollback.
These non-floating machines have unlimited research count, STORE1 and CLIP1,
with no research callback, inventory conditions, sounds or effects.

The bounded parser accepts the whole three-task, translation-only program
with predecessor-relative wait mode1. It retains separate startup, task
start/update/finish and repeat-settlement ticks. Task16 reapplies authored
position and Euler rotation while retaining current scale; each leg captures
its actual starting position. Stored state includes those captures, all task
clocks, exact pose and pending automatic startup/repetition. No-rollback
programs reject saved rollback phases/captures and malformed clocks without
mutating the destination. Script activation cancels/rearms this repeating
forward group without resetting its pose immediately; reset cancels it.

The original `G.dff` models contain skinned geometry, so rigid-only clipping
was insufficient. Non-floating motion now admits either the existing rigid
clipping path or a pure **bind-pose skinned** subtree. Each material-split
skin receives its original atomic sphere center and registers clipping
before or after deferred render-object creation. Animated skins, mixed
rigid/skinned subtrees and unsupported materials/backends remain gated;
starting animation revokes bind-pose clipping. Motion cannot start, advance,
restore or qualify as a linked target before its rendering gate succeeds.
The FLOAT clipping/collision path is unchanged and does not use this new
skin admission path.

All **63** focused regressions pass: 50 PAL4 motion/platform/scene tests,
10 DFF tests and 3 mesh/Vulkan tests, including the real Vulkan frame test.
New checks cover both originals over repeated cycles, every-tick JSON
restore, both explicit endpoints, scale/axes, corrupt saved captures/clocks,
activation/reset and renderer gating. Original model tests verify complete
bind-pose registration, missing backend rejection and mixed-subtree rejection;
the mesh test verifies deferred registration and revocation on animation.
Affected all-target checks, formatting and the release build pass.

Final-release live validation passes for both original blocks: renderer
admission, automatic trajectories, pause, pending-start/outbound/explicit-return/
completed-group/repeat-settlement reloads, subsequent cycles, unchanged axes
and PNG readback. Owned game and slots96/97 are removed; user saves are unchanged.
M20 wait-mode2 programs, other automatic compounds and animated-skin clipping
remain gated. Floating motion census remains **71**; these are non-floating
mechanisms, not additional rideable surfaces.

### Native camera-orbit prerequisite

The four standalone M08/2 and M08/3 `camera1`/`camera2` programs contain task11,
using `viewfloor.cam` and `restoreMode5.cam`. Their camera files each contain
one named record and a `SCLD_Extend` cached eye/look-at pair, not a waypoint
animation. The correctly invoked original `M08.csb` string-table inspection
does not contain either mechanism name or either camera filename.

Native task11 startup (`0x005931d0`) builds camera-data tasks, temporarily
changes the global input mode and disables camera collision.
Completion (`0x00593350`) restores those settings and performs the authored
autoseek. These ownership and controller semantics are **not implemented by
this prerequisite**; enabling task11 on an ordinary script camera run would
not reproduce them.

The inner camera-data task (`0x00591800`, update `0x005920d0`) confirms that
the float at record+0x2c is distance, record+0x30 selects eye/look-at coordinate
mode, and record+0x34 is duration. Noninstant startup derives angular deltas
from the named cached vectors. Mode1 interpolates the captured look-at,
yaw/pitch deltas and distance; it does not linearly move the eye while
immediately snapping the look-at. Its orbit endpoint is:

```text
eye = look_at + (-sin(yaw)*cos(pitch)*distance,
                 sin(pitch)*distance,
                -cos(yaw)*cos(pitch)*distance)
```

The camera reader now exposes this bounded mode1/noninstant family with
auxiliary integer fields `(-1,-1,0)`, positive finite distance/duration and
finite named vectors. VM camera runs use the orbit interpolation only with
a known, unrolled current target: either the shared current target or the
leader when the transform actually faces that point. The target is cleared
on block replacement and explicit camera restoration; saved views restore
their own target with the transform.
Scripted timed mode 0 uses the same bounded inputs but interpolates the
captured camera eye to `SCLD_Extend_eye` instead of moving the look-at
anchor (`0x00591853`–`0x005918f7`, `0x0059217e`–`0x005921cc`). The
look-at follows the sampled yaw, pitch and distance from that eye; it
does not snap to the header point at shot startup. Original `M05/1/MC001`
shot `003` covers the midpoint and endpoint. Mechanism camera admission
remains restricted to the already verified mode-1 family.
Scripted shots can start from a rolled view when its target and camera
basis are known. Retail captures the stored Euler baseline at
`0x00591853`–`0x00591867`, derives the angle deltas separately from
eye/look-at vectors at `0x00591ad4`–`0x00591f68`, and changes only yaw and
pitch in the ordinary timed update at `0x005921f7`–`0x0059223e`. The
rolled M05 shot regression distinguishes the Euler baseline from the
geometric directions and checks that the view retains roll without freezing
it: a `giCameraCtrlYPR` change to roll survives the following shot update.
That update still takes yaw and pitch from the shot's original interpolation.
`giCameraCtrlYPRD` also writes the live roll, and a successful preset selection
sets it to zero (`0x005eab9b`–`0x005eaba9`).
An isolated native startup with the fixture's cached vectors and a
pitch/yaw/roll of `(20, 30, 15)` produced yaw and pitch deltas of
approximately `-174.70` and `-13.05` degrees, respectively.
Mechanism admission is unchanged. Unsupported formats, ambiguous bases,
poles and unknown targets retain the legacy fallback; that fallback is
not claimed as native parity.
At `0x005920e2`–`0x00592101`, retail stores the rounded float elapsed time
but compares the still-unrounded x87 sum to the duration. Thus a shot can
publish its endpoint without finishing in that scan. The next scan can
finish it even with zero delta, using the stored elapsed. The running
camera scheduler calls the timed update without testing delta for zero
(`0x005ec0f8`–`0x005ec10d`). When a scan runs with zero delta, a scripted
orbit reapplies its current sample (including live roll) without advancing
the shot clock. This does not turn an agent-paused frame into a camera scan.
Invalid deltas are ignored and completion clamps at the authored duration.
No extra input lock is introduced here.

Five focused regressions pass: named-property decoding and malformed/unsupported
admission, moving look-at and authored distance, shortest-arc yaw and target
validation, legacy polyline timing, and all four original M08 records including
midpoints, cached endpoints, pause and exact-duration completion. Affected
all-target checks, formatting and the release build pass.

Final-release live validation of original M15/2 `trans19` / `func7007`
passes all four `viewG` camera trajectories against an independent orbit
oracle, including intermediate eye/orientation, endpoints, script wait
progression, pause, PNG readback and replacement during an active camera
shot. The existing jigsaw fallback is used to reach that original callback;
this is a camera check, not puzzle-gameplay parity. User-save hashes are
unchanged and owned test slots are removed.

Task11's proximity admission, retrigger/disappearance lifecycle, scoped input
ownership and autoseek/preset integration remain pending. M14 task11-14
compounds remain gated wholesale. No floating motion program or rideable
surface is added by this slice.

### Per-player camera following

Native `giCameraAutoSeek` (`0x005d4040`) forwards the boolean's low byte to
the party manager. Its setter (`0x00441260`) clears all four player flags
at `player+0xb0c` (player stride `0xb14`), then assigns the current leader's
flag. Switching leaders does not transfer that flag. This is separate from
movement locking and from immediately seeking the camera to a player.

`giCameraSetMode` (`0x005d2f80`) also invokes the same setter with its second
argument. The wrapper runs that setter even when preset selection fails.
Omitting this side effect after implementing autoseek would
leave some original scripts with following disabled after their cutscenes.
Task11's authored autoseek field is a different operation: its completion
reselects the camera preset and seeks to the leader, not the party follow-mask
setter. It must not simply be routed to `giCameraAutoSeek`.

The session now persists four `camera_follow_players` flags. The existing
all-player following default is retained until a script selects a follow
target. `IPal4GameContext::camera_follow_enabled` reads the bound session
for the controller's selected player; binding that context before scene
publication remains required. The p7 party controller checks the flag only
after movement, collision/event evaluation and animation updates, so turning
following off cannot accidentally lock movement or overwrite a durable
script lock.

The bounded disabled-follow path suspends the p7 camera block, including
its orbit input. Manual orbit controls around a fixed non-leader target
remain unsupported; this is not a claim of native manual-camera parity.
Enabled free-camera orbit settings still have their existing reset behavior
on reload. This slice persists the follow mask and retains disabled fixed
views, not native presets or free-orbit controller settings.

Two focused regressions verify clear-all/current-leader semantics, leader
changes, underlying lock preservation, JSON persistence and the bound
host-to-controller getter. All ten camera-related regressions, affected
all-target checks, formatting and the release build pass.

Final-release live checks pass in original Q01 for leaders0 and1: matching
and nonmatching follow masks, real ground movement with control unlocked,
camera-block gating, saved flags, enabled following after reload and exact
disabled-view restoration. The original M15/2 `trans19` / `func7007` callback
also passes its disable/restore follow-mask transitions along with all four
`viewG` trajectories, waits, pause, PNG and active-shot replacement.
User-save hashes are unchanged; owned test slots are removed.

The standalone M08 task11 lifecycle and native preset work is described in
the following sections. Camera distance optimization and M14 task11-14
compounds remain incomplete; floating motion/surface census is unchanged.

Q05's `ev_Q05_Q05_6` and `ev_Q05_Q05_7` run `func1021` and `func1023`.
Both load N06, reposition/turn the player, and call
`giCameraSetMode(2, true)` (CSB system ordinal 80 at `0x0158` and `0x015c`,
respectively). The N06 exits `func1022` and `func1024` select mode 0
with following enabled for both the Q05 and Q05P branches. The native
wrapper seeks to the player and enables their follow bit for the
mode-2 call. N06 selects an authored indoor angle, not a world-space
fixed camera; entering a block is not by itself a reason to suspend
following. In a live OpenPAL4 replay, the Q05P entrance selected a 249.6-unit
orbit whose target moved with the leader inside N06. The N06 exit returned
to Q05P with a mode-0 orbit still following the leader. This checks
ownership, not the native mode-0 player-frame yaw adjustment.

M07/6's `ev_M07_6_3` starts `func7005`, which calls `func1023` at `0x038e`.
This is an authored fixed-view transition rather than an indoor orbit preset.
`func1023` loads M07/7 at `0x00de`, locks the player, disables
following at `0x0130`, and runs the shipped instant `viewLadder_out.cam`
at `0x0240`.
The script commands player movement under the shot at `0x039e` and restores
mode 5 with following enabled at `0x0656`, before unlocking at `0x0690`.
This is a fixed shot during scripted traversal, not evidence of an
unlocked, persistently fixed subscene camera.

A live OpenPAL4 replay stepped the leader outside and then in contact with
the M07/6 volume, without invoking the callback directly. Contact started
`func7005` and its unchanged script entered block 7. While the leader moved from approximately
`(-1290.14, 177.57, 1698.21)` to `(-1265.38, -0.43, 1548.47)`, the
camera held eye `(-1235.89, 285.86, 1218.18)` and target
`(-1293.33, 0, 1814.74)`, matching the shipped camera record. The
script's final mode-5 call returned the target to the leader. This
compares against the retail script and asset, not a live retail frame capture.

### Native preset geometry and durable gameplay orbits

This slice supersedes the earlier missing-preset-geometry and free-orbit-reset
limitations above. The original manager initializer (`0x005ea5ff-0x005ea6d8`)
stores six 20-byte profiles at manager+0x44. `0x005eab30` selects a profile,
applies yaw, pitch, zero roll and distance, and configures distance optimization.
The unobstructed profile geometry is:

| Mode | Yaw (degrees) | Pitch (degrees) | Distance |
| --- | --- | --- | --- |
| 0 | 225 | 26 | 538 |
| 1 | 180 | 18 | 249.6 |
| 2 | 240 | 18 | 249.6 |
| 3 | 120 | 18 | 249.6 |
| 4 | 180 | 18 | 480 |
| 5 | 225 | 7 | 293 |

The script wrapper (`0x005d2f80-0x005d3014`) seeks to the player unconditionally
for modes0/5, even when its second argument disables subsequent following.
Modes1-4 start from a zero look-at, then seek to the player only when that
argument is true. The follow-mask setter runs afterward. Preset geometry,
this target selection and follow-mask sequencing are now implemented.
The selector rejects out-of-range modes at `0x005eab37`–`0x005eab45`
without replacing the preset or its collision flag. The wrapper ignores
the selector's return value and uses the retained mode for target selection
before applying the follow mask (`0x005d2f92`–`0x005d300f`).
Selecting a preset does not cancel an in-flight camera-data task.

For collision-enabled follow, the original keeps current and desired
radii separately (`0x005e86a0`). While recovering, it advances the trial
radius toward the desired radius by `106.9f32 * delta`, rounding only
after adding to the old radius (`0x005e86e0`–`0x005e8700`), then rebuilds the
probe geometry (`0x005e9640`), and checks four world-space segments
(`0x005e9930`) before trying the secondary constraint (`0x005e9c20`).
In a controlled native update, a current radius of 60 and a desired
radius of 100 recover to approximately 70.69 in 0.1 seconds without a
hit; a primary hit can reduce the radius to 45, and a secondary
constraint can cap recovery at 55. The recovery path has a radius floor
of 5. The trial rebuild replaces only the segments: the secondary test
still uses the oriented box from the last pose rebuild at the old radius.
Controlled calls to the point/box routine (`0x005fa030`) accepted the
boundary and points 0.004 units outside; 0.006 units outside was rejected.
The tolerance constant is 0.005. At full radius the first primary hit
stores a shorter radius without publishing a new transform in this
update (`0x005e9e90` calls the optimizer last). In the shortened branch,
the final radius is published by a pose rebuild.
The follow-pose rebuild (`0x005e94cc`) keeps the eye's X radius product
wide until it adds the aim coordinate, but adds already-rounded
products on Y and Z. The published eye and the recovery box use the
same eye construction.

The four probes run parallel to the camera axis, starting 14.96 units
from the aim point in up, down, left, right order (`0x005e9640`).
For up and right, the builder rounds the Z offset before adding it to
the aim point, then rounds the X travel before adding it to the start.
Down and left swap those two spill axes. The other products stay wide
through their additions. OpenPAL4 uses the resulting segment endpoints
both for the raycasts and for the recovery box.
The world-hit scan (`0x005e9930`) keeps the first hit on an equal segment
fraction. A native probe with only the world query substituted selected
the left hit at equal depth, then the right hit when it was closer.
The BSP wrapper (`0x005fdc80`) and the EVF wrapper (`0x00660d00`)
both store the segment delta, then compute the hit position from the
fraction. X and Y keep the product wide through the add; Z rounds the
product first. With identical inputs on all axes, the native hit bits
are `(0x40d768b9, 0x40d768b9, 0x40d768ba)` in both wrappers.
The BSP triangle test admits small excursions beyond either endpoint
and publishes the raw fraction rather than clamping it. A native single-leaf
fixture against a Z=0 triangle returned `0xb6a7c5ac` for a probe
starting 0.000005 beyond the plane, and `0x3f80002a` for one ending
0.000005 short. Increasing either gap to 0.00002 missed.
The same narrow phase (`0x007a225e`–`0x007a24cd`) compares against
determinant-scaled tolerances before division, with explicit single-precision
stores between wide operations. In a 600-ray native comparison of oblique
fixtures, the reconstructed math matched all hit/miss decisions and
fraction bits. The prior normalized comparisons accepted some rejected
edge rays and could shift a hit fraction by one float.
The single-leaf fixture also hit on a parallel ray at X=-1.00001
next to the triangle's X=-1 edge, but missed at X=-1.00003. The
same accepted/rejected offsets apply at its lower corner. OpenPAL4's
BSP sector bounds are conservatively padded for the two possible
negative barycentric weights so this coarse filter cannot discard those
hits before the triangle test. EVF bounds are unchanged.
The closest segment hit is
converted to distance from the unoffset aim point, floored at 19, and
cached together with its world-space point. The conversion calls the
same lookup-based vector length as GOB interaction (`0x005e9a93` →
`0x006677a0`). With an offset of 14.96 and a hit 40 units down the
probe, the original radius is `0x422ad257`, not exact Euclidean
distance. When recovery has no fresh hit, the native cached-point test
(`0x005e9c20` → `0x005fa030`) compares face excess to 0.005 without
rounding the expanded face to `f32`. In an identity-frame fixture with
a side extent of 14.96, the cache holds at `0x416f70a3` and releases
at the next float, `0x416f70a4`.

The cached-point test uses the box from the current radius, not the
longer recovery trial. The native builder (`0x005e9b30` → `0x005f9ee0`)
transforms all eight probe endpoints into the camera frame before finding
minima and maxima. A fixture with aim `(8000, 200, 6000)`, yaw 0.7 radians
and radius 40 uses the stock scalar RenderWare transforms. At world
Y 200 and Z `0x45baf5b0`, retail holds at X `0x45fa2808` and releases
at `0x45fa2809`. An idealized 14.96-unit side extent releases both.

Native queries cover the
RenderWare world and a separate camera-only callback. Class-4 EVFs feed
that callback, not the scripted movement trigger registry. OpenPAL4 now
excludes them from script trigger registration. Its EVF decoder can recover
the camera mesh and atomic frame from the bounded clump payload, without
reading into the next event to satisfy the overstated atomic extension
length. Original Q01 and Q05 assets cover both the 46-vertex/88-triangle
`camWall` mesh and four-vertex panels.

OpenPAL4 now uses the four probes and separate current/desired radii.
Its scene-local collider uses front-facing triangles from BSP sectors'
RenderWare collision plugin (including its optional triangle remap) and
two-sided triangles from frame-transformed class-4 EVF meshes. This
does not change navigation or movement-event queries. BSP candidate
selection uses sector bounds rather than the retail collision tree, and
the older collision plugin format is not supported.

The M17/2 agent replay isolated the camera updates with 50 ms steps. At
the obstruction, the first update still published radius 469.042; the
next published 19.000. Returning to clear space published 24.345 on the
first step and eventually restored 469.042. The same build boarded
`trans01`, rode it to the far dock, and dismounted above the dock floor;
the static wall still stopped direct movement and allowed a glancing pass.
Agent pause/step supplies the camera's delta without changing the party
component's movement clock.

The Rust VM and p7 controller now share session-owned orbit settings rather
than independent guessed offsets. Conversion to the controller's existing
diagonal-XZ convention is `rotation = radians(yaw-225)`,
`height = sin(pitch)*distance` and
`diagonal_distance = cos(pitch)*distance/sqrt(2)`. Explicit seek-to-player
uses the current shared orbit, not a hardcoded `(0,300,300)` reset.
Both selected mode and subsequent user adjustments are saved; scene/controller
replacement and reload retain them. Until a script explicitly selects a
preset, the pre-existing startup orbit remains unchanged.

The controller no longer clamps an authored height/distance on idle frames.
In particular, mode5's approximately35.7-unit height is below the existing
manual pitch clamp and must survive an unlocked update. The existing manual
limits apply only when the corresponding input actually changes a value.
The fixed-pivot keyboard section below adds bounded yaw controls. Native
temporary mouse peeking remains unimplemented.

Explicit mode-0/5 selection also corrects the preset yaw against the selected
leader's frame (`0x00423be0`, `0x00423d40`). The correction takes the rotation
angle of the yaw-only preset relative to the inverse, normalized player frame.
It subtracts that angle for a positive axis Y, adds it for a negative axis Y,
and leaves yaw unchanged when the axis has no Y component. The half-turn case
recovers the axis from the diagonal instead of using the vanishing skew
vector. Controlled native axis extraction and yaw application produced a
151.28-degree yaw for a player frame with 180 degrees yaw and 60 degrees local
pitch, versus 180 degrees for the upright frame. OpenPAL4 applies the
correction once on the script mode call regardless of subsequent following,
without changing preset pitch, distance, or camera-task ownership.
In the M07 ladder replay the authored shot stayed fixed through traversal.
The following mode-5 view restored at 161.00 degrees, matching the leader's
161-degree frame instead of the uncorrected 225-degree preset.

The registered `giPlayerSetLeader(int)` handler (`0x005d2b50`) changes leaders
through `0x00440f40`. Reselecting the same slot exits early. A changed, loaded
leader inherits the old leader's follow flag through `0x00441260`; the
controller then binds `MainCamera` to that actor, seeks it, and applies the
signed correction from the camera's **current** yaw (`0x0044103c`,
`0x004239f4`–`0x00423a33`). Controlled calls verified both follow-flag values
and that seek then target-anchored yaw preserve pitch, roll, and effective
radius, with the actor target accessor and RenderWare rebuild stubbed.
OpenPAL4 rebinds the unowned live view on this script command without
reselecting a preset or writing the shortened live radius into the desired
orbit. Active shots retain their displayed framing; the port does not yet
model a separate background `MainCamera` during those shots. Scene restore,
menu selection, and special controller rebinds are unchanged.

Two new focused regressions exercise all six profile conversions, adjusted
orbit JSON persistence, invalid input rejection and shared bridge state across
controller replacement. All eleven PAL4 camera-related tests (including the
original M08 files), PAL4-only all-target checks, formatting and release build
pass with the existing prebuilt native dependencies.

Final-release live validation passes the original M15/2 `trans19` / `func7007`
callback: all four native `viewG` trajectories, wait progression, pause, active
shot replacement, and mode5's radius293/pitch7 return without a reload/unlock
snap. Q01 tests pass matching/nonmatching follow masks for leaders0/1,
ground movement, adjusted-orbit persistence, stable enabled and disabled
views after reload, and PNG readback. The original C03 callback, both motion
waypoints, actual-mesh rider transport, pause, no implicit rollback and
nonstored reload also pass. User-save hashes remain unchanged and owned test
slots are removed.

The next section adds bounded standalone M08 task11 execution. Distance
optimization and M14 compounds remain incomplete, and floating coverage
remains71 motion programs,146 empty surfaces and127 singleton boarding-script
programs.

## Standalone M08 object-camera tasks (unobstructed)

The four original MACHINE controllers `M08/2/camera1`, `M08/2/camera2`,
`M08/3/camera1` and `M08/3/camera2` now execute their standalone task11
programs. `camera1` loads `viewfloor.cam`; `camera2` loads `restoreMode5.cam`.
This is additional controller support, not additional floating geometry:
the census remains71 motion programs,146 empty surfaces and127 singleton
boarding-script programs.

Native evidence from the original executable:

- The nearest-object route (`0x004253ac` through `0x00425408`, nearest search
  `0x005a6610`) checks the interaction key, horizontal radius and authored
  height tolerance, then invokes activation slot`0x50`. These are manual
  interactions, not automatic radius triggers. Both centers can lie inside
  each other's60-unit radius; only the nearest eligible object is selected.
- Machine reader `0x005a1720` reads repeat/auto-touch and the task lists.
  Activation `0x005a1400` rejects busy/exhausted groups and decrements only a
  positive research count. Update `0x0059f000` checks count zero after group
  settlement before removal. All four original counts are`-1`, so
  `camera1`'s authored auto-disappear flag does not remove it.
- Task11 startup `0x005931d0` resolves the scene/block CAM file, replaces the
  camera task group and starts its records. It saves the global input/system
  mode and camera-collision flag (`+0x1a8`), then selects mode0 and clears
  that flag. This is separate from the renderer's distance-optimization
  setting. Update `0x00593350` waits for camera completion and restores those
  saved values. Its optional autoseek reselects the current preset
  (`0x005eab30`) and seeks the player (`0x005e9e70`); it does **not** call the
  per-player follow-mask setter.

Admission is deliberately narrower than the native dispatcher: a manual,
nonrepeating, nonstored, unlimited, unconditional singleton task11 with
wait-mode1, zero delay/expiry and no floating/collision/activation companions.
The shipped mechanism census finds only these four M08 singleton programs.
The other four task11 uses are the M14/3 `ctrl_trans02`, `ctrl_trans08`,
`ctrl_flat01`, and `ctrl_flat02` compounds, all admitted by the later
traversal integrations below. There is no additional singleton task11
fixture in this corpus to drive broader standalone CAM admission.
The referenced CAM file must contain exactly one supported noninstant
coordinate-mode1 orbit, and its starting target must be known and unrolled.
Missing/unsupported assets fail before consuming an activation or acquiring
input ownership. Successful Task 11 startup replaces the shared named-shot
catalog; the mechanism loader (`0x0059320b`–`0x00593212`) and script
lookup (`0x005e39c9`–`0x005e39d0`) both use the same singleton
(`0x00524a00`). The catalog is not restored when Task 11 completes.

Task 11 starts on the first GOB scan, even at zero delta: its
predecessor-free wait mode 1 compares the clock and zero wait inclusively
(`0x005ebeb5`–`0x005ebed3`). It appends and arms the child shot
(`0x005932b9`, `0x005932ec`) without starting it. The next shared camera
scan starts that shot without consuming interpolation time (`0x005ec132`
–`0x005ec154`); interpolation first advances on the scan after that.
Reaching the endpoint leaves the playback queue busy until a distinct scan
recognizes the finished shot (`0x005ec0f2`, `0x005ec175`); Task 11 then
observes completion on the GOB pass of that same frame, including at zero
delta. Retail scans shared camera playback first (`0x0058e109` →
`0x005e9ea1`), then enters the field update (`0x0058e13f`). Task 11
starts or completes at its own position in the ordered GOB registry
(`0x005a6498`–`0x005a64a8`), so obstacles before and after it can see
different controller states on the same scan. The scene loader registers
standalone camera machines in that pass; both shipped M08 blocks are tested
through the loader rather than by manually inserting the fixtures.
A weak, transient session input lease blocks manual movement,
camera adjustments, gameplay menus, save/load hotkeys and new interactions,
without changing durable script locks or the follow mask. Completion reselects
the current preset (native default0 if none has been selected), discards
previous manual orbit adjustments as the native selector does, seeks the
leader and releases the lease. The same unlimited controller still rejects
touch on that scan and on the next GOB scan, which recognizes the finished
primary group. The following machine update clears busy (`0x0059f065`);
touch checks that flag at `0x005a141c`. Agent `script_running` includes
pending/running object-camera tasks, not the machine's settlement scans.

Reset, activation changes, disable/unload, explicit seek/transform restoration,
and scene replacement cancel ownership without a completion autoseek.
Replacing playback with `giCameraRunSingle` or `giCameraRunCircle` instead
leaves the standalone mechanism and its input lease intact: Task 11 polls
the shared queue-complete byte (`0x00593380`), so it autoseeks only after the
replacement queue settles or is cleared by `giCameraPrepare`. An isolated
retail execution verified that the busy byte state leaves the task pending,
and completion restores input, reselects the preset and seeks. Cleanup cannot
clear a replacement owner's input lease. On task startup OpenPAL4 saves and
disables the effective camera-collision flag. Completion restores the saved
flag before optional preset selection, which can replace it with its own
default; explicit cancellation restores without autoseek. Neither operation
changes render distance optimization.
Camera wait continuations capture their run generation instead of waiting on
an unrelated replacement run. Cancellation uses scoped cleanup rather than
leaving the native global mode0 latched after a task is destroyed.

Fourteen camera-related shared tests and the PAL4 fileformat camera regression
pass, including original admission/nearest selection, busy/reset ownership,
empty/multiple/unsupported CAM rejection and M14 compound rejection.
PAL4-only all-target checks, formatting and release build pass using the
existing prebuilt native dependencies.

### Camera collision, distance optimization, and circle playback

Owned `pal4_dump.exe` disassembly establishes three additional camera syscalls:

- **`giCameraSetCollide(bool)` (`0x005d3f20`):** writes `(collide == 1)` to
  `[cam + 0x1a8]` on both camera controllers (`0x8be8c0` / `0x8be8c4`).
  Preset selection (`0x005eab30`) replaces that flag: modes 0 and 5 enable
  it; modes 1 through 4 disable it. OpenPAL4 uses the preset default unless
  a script overrides it; selecting a preset again clears the override.
  The flag gates the four-probe follow-camera collision path at `0x005e86b9`,
  independently of the renderer's distance-optimization setting.
- **`giCameraSetDistOptEnable(bool)` (`0x005d4770` -> `0x00662a00`):** writes
  `enable & 0xff` to `[render_ctx + 4]`. When zero, the distance-opt atomic callback bypasses
  culling and material updates but still invokes the underlying renderer
  (`0x00662730`–`0x00662815`). Native replay confirms that disabling it on
  an already-faded atomic retains its last RGBA until updates resume.
  OpenPAL4 publishes the transient session flag to the scene renderer. Main
  and offscreen Vulkan passes bypass distance optimization on registered meshes
  without clearing their tint or skipping ordinary visibility and frustum checks.
  Re-enabling samples the current camera distance on the next draw.
- **`giCameraRunCircle(bool)` (`0x005e3bc0..0x005e3d37`):** returns `0` if no
  prepared `.cam` entry exists; otherwise clears and arms the camera queue.
  It enumerates the name tree in order (`0x00524e40`, `0x00524e60`): names
  compare as case-sensitive unsigned bytes up to the first NUL, and the
  first record for each name wins (`0x00525039`, `0x00525f90`, `0x00526197`).
  The first shot starts on the next camera scan. Each successor uses
  wait mode 1 with zero delay: it starts only after the predecessor has
  finished and its wait clock is strictly past that finish time
  (`0x005ebed4`–`0x005ebeec`). The start scan does not advance the shot,
  even for instant shots; the last shot's finish is counted on the
  following scan (`0x005ec0b0`–`0x005ec17e`). A nonempty circle returns
  `1` and waits for queue completion when the low byte of `sync` is nonzero.
- **`giCameraRunSingle(string, bool)` (`0x005e39a0`):** a missing named
  record returns `0` before changing the playback queue (`0x005e39d0`–
  `0x005e39db`, `0x005e3afa`). A found record returns `1` and arms one
  camera-data task in wait mode 3 (`0x005e39e4`, `0x005e3a95`–
  `0x005e3ab0`), with no predecessor. Even an instant record publishes
  its pose on the first camera scan, finishes on the next, and is
  counted on the following scan. The continuation uses the sync
  argument's low byte (`0x007dbc50`–`0x007dbc58`) and waits when that
  byte is nonzero (`0x007dbd00`–`0x007dbd12`).
- **Instant camera framing:** the instant branch (`0x00591912`–`0x00591998`)
  bypasses the cached vectors and reads the header's look-at, pitch, yaw,
  roll and distance. It builds the ordinary camera basis (`0x005e93b0`)
  and clamps distance to 5–45000 (`0x005e8ef0`). Nonzero coordinate mode
  keeps the authored target and moves the eye; mode 0 keeps the current
  eye and derives the target from orientation and distance. The latter is
  authored in `Q09/Q09Y/MC001.cam`, shot `010`.
- **Camera waits:** the single, circle, and explicit `giCameraWait`
  continuations all poll the same queue-complete byte at `cam + 0x1c`
  (`0x005e3b26`, `0x005e3d56`, `0x005e3e8f`). Replacing a shot while
  any of these scripts is waiting keeps it suspended until playback
  is idle, rather than releasing it when the original shot is removed.
- **`giCameraSeekToPlayer` (`0x005d3f90`):** recenters the active camera
  through `0x005e9e70` → `0x005e8800` → `0x005e8e90`, then publishes the
  pose to the renderer. `0x005e93b0` rebuilds the eye using the live Euler
  angles and current radius (`+0x3c`–`+0x48`), not the saved preset.
  OpenPAL4 translates the live view when its target is known; otherwise
  it retains the gameplay-orbit fallback. A native seek with current radius
  19 and desired radius 538 preserved both radii and the cached world-space
  hit. The live-view recenter therefore leaves obstruction recovery intact
  for the next update and preserves the basis and camera task queue.
  A pending shot still starts, and an active shot resumes on its existing clock;
  neither case releases an outstanding camera wait.
- **`giCameraPrepare(string)` (`0x005e3950`):** clears active and queued
  playback before opening the requested file (`0x005e3952`–`0x005e3961`),
  without seeking or applying a new pose. An open failure returns `0`
  and leaves the previous named records available; an open success
  clears and replaces the catalog (`0x00524faf`–`0x00524fc3`). A mechanism
  waiting on camera playback observes the cleared queue and proceeds
  through the normal task-11 completion path (`0x0059337e`–`0x005933d0`);
  preparing a camera does not cancel its enclosing mechanism group.


Final-release live checks pass all four original M08 programs with20
independently computed trajectory samples each, exact endpoints, pause,
manual movement/camera/menu suppression, preset autoseek, unchanged durable
lock/follow flags, unlimited retrigger, interrupted/nonstored reload and
working camera input after scene cancellation. The original M15/2
`trans19`/`func7007` four-shot callback, waits, pause, active-shot replacement
and PNG capture still pass. User-save hashes remain unchanged; owned slots
and game processes are cleaned up.

Mode-0/5 environmental adjustment remains incomplete; the ordinary movement
trigger and the remaining integration issue are described below.
Multi-record/instant CAM
families, simultaneous object-camera owners, finite/stored/conditional
controllers and M14 mixed task11-14 programs remain gated.

### Automatic yaw after ordinary movement

The mode-0/5 branch is not a continuous follow-camera adjustment or a
world-geometry probe. After the keyboard-yaw helper, the field controller
reads the active profile's fifth integer at `0x00424478`–`0x00424497`.
For the non-climb route it requires a nonzero movement result from the
embedded controller at `+0x5c` (`0x004245b6`–`0x004245c6`).
That virtual resolves through `0x008436f8` to `0x004272a0`; in its normal
input mode, `0x00427ff0` sets the movement result after dispatching a
direction action. The result is not an accepted displacement or a
successful floor query: the forward arm sets it unconditionally after
the movement call (`0x004280c0`–`0x004280ca`).

On that path, the controller either invokes the gradual helper at
`0x00424635` (configured at 150 degrees/second) or makes the remaining
target-anchored correction at `0x0042464a`, depending on its yaw latch.
The branch that falls through with no movement owner sets the rearm field
at `+0x10`. Holding manual keyboard yaw suppresses automatic correction
for that update; the release edge rearms the gradual step. Neither the
profile gate nor the movement result is a check of the actor's follow
flag. The distinct native-climb call at `0x0042458f` is not covered.

The shipped `Q13.csb:N06_Q13_init` selects mode 0 with auto-seek
(bytecode `0x003c`–`0x0048`); `M17.csb:func7001` selects mode 5 with
auto-seek (`0x144e`–`0x145e`) before returning control in M17/5. These
are authored setup points, not captures of the subsequent movement.
In an isolated retail dispatch replay at 100 ms, a positive 90-degree
error from yaw 225 yielded yaw 240 for normal movement, 225 for idle or
an ineligible profile, 245 for manual hold, and 315 with the gradual
latch already clear. Release from 245 yielded 260. The replay ran real
input dispatch, profile/latch branches, and camera yaw setters; it
stubbed interaction/climb arbitration, movement geometry, angle extraction,
renderer rebuild, and singleton lookups. Pitch, roll, and current radius
were unchanged.

Do not wire this to the port's generic `has_input` or accepted position.
Retail's forward action consumes the actor frame before this camera
branch (`0x0042733f`–`0x00427385`, `0x00427553`–`0x004275f0`).
OpenPAL4 currently derives a heading from the camera basis and turns the
actor toward it during movement. Applying the same correction to that
new heading can feed the camera back into the port's movement input and
undo manual framing. The missing integration fixture is a matched
mode-0 or mode-5 retail action trace through idle, manual yaw hold and
release, and sustained movement, with pre/post actor heading, direction
action, camera yaw, and the `+0x0c`/`+0x10` latches on each update.
The available retail executable cannot reach a live field scene, so this
trace has not been captured. No camera or movement behavior changes here.

## Fixed-pivot keyboard camera orbit

The existing Q/E bindings can now turn a known fixed camera without
following or recentering on the leader. This is a bounded keyboard-action
implementation, not a claim that the original physical key mapping or all
native manual camera controls have been reproduced.

Native evidence from the original executable:

- Player update `0x0043e5c0` checks the per-player follow flag at`+0xb0c`
  before seeking the leader. The flag does not disable general yaw input.
- Gameplay input calls keyboard yaw helper `0x00424bb0` at`0x004244c5`,
  before testing the profile's fifth integer. That integer gates later
  automatic/environmental correction, not the keyboard helper.
- The helper changes the current core yaw by`dt * 200` degrees
  (`float[0x00843624]`) through absolute setter`0x005e8f50`, preserving the
  existing look-at, pitch and radius. The positive action wins when both
  actions are held. Neither the helper nor the setter seeks the player or
  changes the follow mask.
- The stock physical keys are comma and period, not the port's Q/E aliases.
  Scan codes `0x33` and `0x34` map to internal codes `0x2c` and `0x2e`
  (`0x00407d59`, `0x00407d63`). The input table at `0x008a2788` and the
  reducer's 16-byte stride map those codes to records `+0x1978` and
  `+0x1998`. An isolated run of the yaw helper from 225 degrees at 125 ms
  passed 250 and 200 degrees respectively to the target-preserving setter.
  An end-to-end poll/reducer/yaw replay confirmed no turn on the first
  raw down poll, a turn while held and on the first raw up poll, and no
  turn from the second up poll onward. With both keys held, comma wins.
  OpenPAL4 exposes the physical keys (Windows message scan codes or
  winit physical codes) through the ordinary held input state, with no
  added poll delay. Stock keys take precedence over
  the retained Q/E aliases. This does not establish a right-stick or wheel
  mapping.
  The port controller regression uses both the stock keys and Q/E at
  125 ms and puts the leader away from the authored pivot. From eye
  `(110, 70, 30)` and target
  `(10, 20, 30)`, it checks eye `(100.63078, 70, -12.261826)` for positive
  yaw and `(100.63078, 70, 72.261826)` for negative yaw, with unchanged
  pivot, eye-target distance and follow ownership. Both keys select positive
  yaw. No retail producer-to-camera consumer path was established for a
  gamepad axis, unmodified mouse drag, or the wheel; the port's mappings
  for those inputs are not evidence of retail behavior.
- The temporary mouse peek at `0x004246aa` through `0x004248e0` accepts
  either Ctrl key. Scan codes `0x1d`/`0x9d` map to internal codes
  `0x82`/`0x83` (`0x00407c7d`, `0x00407ec1`) and action records
  `+0x1ed8`/`+0x1ee8` (table `0x008a2788`, reducer `0x00407fa0`).
  In a native input-reducer replay, the first raw down sample was not yet
  a held action, and the first raw up sample was still held. Each change
  reached the camera's action records on the next poll.
  The first held update captures the cursor and base yaw/pitch without
  rotating. Later held updates apply `-dx * (120 / width)` degrees of yaw
  then `dy * (40 / height)` degrees of pitch. The constructor stores the
  gains as floats from the configured display dimensions (`0x00423347`
  through `0x004233a8`); a native replay checked 800x600, 1024x768, and
  1920x1080.
  In-range changes use relative turns; totals below -60/-20 or above
  +60/+20 degrees use absolute setters against the captured angles.
  Both call the same target-anchored rebuild: the trailing argument to
  `0x005e9ef0` is **1**, even though its pitch/roll or yaw/roll delta
  arguments are zero. The nonzero mode at `0x005e94c6` leaves target
  `+0x74` intact and derives eye `+0x68`.
  A native branch replay with stubbed cursor and camera calls confirmed
  that switching held records does not recapture the base, and that a
  release on one record is ignored while the other is held. An all-idle
  sample without a release edge neither restores the angles nor clears
  the peek. An accepted release restores yaw, then pitch, then seeks the
  player. The ordinary peek branch additionally requires an entry at
  `palGameArena +0x108` and skips it when the entry's `+0x34` is 1
  (`0x0042467d`–`0x004246a4`; assignment at `0x00519343`–`0x0051936a`).
  The arena entry is the first matching `Pal4db.Scene` row selected at
  `0x00519343`–`0x0051936a`; a missing row stores null. Its `+0x34` is
  `Scene.TYPE`, not the live controller's interior/exterior override.
  The arena constructor zeroes the cache (`0x00518283`). `LoadGameplayData`
  (`0x00518eb0`) replaces it; `PostLoad` (`0x00519500`) reads its own
  lookup result to update the control-mode switch without replacing the cache.
  The loading state (`0x0058e93e`/`0x0058e94a`) and the wrapper at
  `0x0051ad2e`/`0x0051ad35` call these stages consecutively, in that order.
  Isolated execution of both lookup tails with an existing cached row
  confirmed that a null match clears it in `LoadGameplayData`, but preserves
  it in `PostLoad`. Matching types 0 and 1 both replace the row in
  `LoadGameplayData` and preserve it in `PostLoad`, while either stage
  sets exterior for type 0 or interior for type 1. Do not equate the
  switch with peek eligibility.
  The movement selector is the same switch: `0x004261d0` writes party
  controller `+0x70`, which aliases `+0x14` in the embedded controller at
  `+0x5c`. The movement virtual at `0x004245c1` calls `0x004272a0`.
  Replaying the setter and dispatcher routes zero (interior) to
  `0x00428270` and nonzero (exterior) to `0x00427ff0`, clearing embedded
  result `+0x10` before the callback and returning that slot, not the
  callback's return register. In the zero-selector branch, the candidate
  point from `0x00428530` can publish the result and an actor-to-point
  vector at `0x004284d0` before the normalized direction goes to
  `0x00427ab0`; displacement remains the wrong cancellation signal.
  The point-input gate at `0x0042843d` uses action index `0x95`
  (`+0x21c8`), which maps through the 16-bit table at `0x008a2788`
  to raw `0x100`. This is the first DirectInput mouse button, not a
  right-stick axis. Replaying the three-button poll at `0x004079cc`
  showed that button indices 0, 1, and 2 update raw codes `0x100`,
  `0x101`, and `0x102` respectively, without touching the other codes.
  The same primary-button record is read in exterior movement at
  `0x0042805b`, after its earlier directional gates.
  The interior point helper converts the OS cursor to client coordinates
  and asks the current camera to unproject a ray (`0x005e9350`). It
  intersects the horizontal plane through the actor's current Y, not
  the collision mesh. In the native replay, supplying ray origin
  `(0, 100, 10)` at actor Y `20` gave `(40, 20, 90)` with direction
  `(0.25, -0.5, 0.5)`, and `(-40, 20, -70)` after flipping only the
  vertical component. A horizontal ray returned failure without changing
  the output. The real plane helper uses the parallel interval
  `(-0.000001, +0.000001)` and the caller accepts an intersection behind
  the origin. This mouse route produces movement direction, not camera
  orbit. The poll reads keyboard and mouse devices, deriving cursor
  deltas from screen positions; neither its three-button loop nor the
  action reducer establishes an axis-to-camera, drag-to-camera, or
  wheel-to-radius binding.
  In the frame dispatcher, `0x00426900` can consume the update at
  `0x00424432`, before yaw and either peek-cancellation path. The special
  route `0x00424ab0` checks an existing owner at `+0x2dc`, then calls the
  cursor-based interaction query `0x00425020`, then tries the climb
  controller at `+0x294` (`0x00421d30`, via vtable `0x008435a4`).
  Only after those paths decline does it call the leap controller's
  gate `0x00422f70` and, on zero, its update `0x004223f0` at `+0x8c`
  (vtable `0x008435f4`). A successful climb resets leap and movement;
  a successful leap resets climb and movement. Both publish their own
  controller pointer to `+0x2dc`.
  An isolated execution with the real vtables and leap gate verified
  the order for an existing owner, a cursor query that consumes the
  update, successful climb, disabled leap, successful leap, and a
  failed leap attempt. Stateful controller callbacks were substituted
  to control those outcomes. The real cancellation tail clears the
  peek fields before updating a special owner; if that update returns
  zero it clears the owner, but still does not run ordinary movement
  that frame (`0x00424594`–`0x004245b1`). Both retaining and releasing
  the owner clear the outer movement result at `+0x10`.
  Only a zero result from the initial special dispatcher reaches the
  ordinary movement virtual. This identifies retail ordering, not a
  port-equivalent result: the port polls scene interaction separately
  in the director, its leap step is local to the party update, and it
  has neither the same cursor interaction claims nor the native
  pre-movement result. An active leap, held button, or script lock
  cannot substitute for that combined frame decision.
  An isolated retail branch replay with an injected arena getter verified
  that null and `TYPE=1` skip both the ordinary peek and the keyboard-yaw
  helper (`0x00424497`–`0x004244c5`); types 0 and 2 reach both.
  The helper still precedes the profile-dependent automatic correction.

  Two early cancellation routes differ. A nonzero result from
  `0x00424ab0` reaches `0x0042450e`, which restores yaw and pitch without
  seeking. When that route declines, a nonzero result from the normal
  movement virtual at `0x004245c1` reaches `0x004245cc`, which restores yaw
  and pitch and seeks before continuing. Both clear the active flag and
  stored angles at `+0x38..+0x48`; isolated execution confirmed the order
  with substituted camera callbacks. Neither route tests the ordinary
  peek's scene gate before restoring. The normal movement virtual
  (`0x004272a0`) clears result field `+0x10`, dispatches one of two input
  handlers based on `+0x14`, then returns the field. Isolated execution
  of its ordinary direction handler (`0x00427ff0`) returned zero at idle,
  one with forward held even when the movement callback returned zero,
  and one with all four directions held, dispatching forward then action
  3. The other handler (`0x00428270`) can set the same result after
  recording a camera-derived direction rather than moving the actor.
  The port currently sums opposing directions before testing for movement,
  so its input vector is zero for all four directions held. Neither that
  vector nor accepted displacement can substitute for the native result.
  The port's `Pal4PartyController::on_updating` exposes three different
  points in the walk path, none equivalent to the native result. Before
  collision, `has_input` describes the already-summed camera-relative
  direction, while `moving` describes ramped speed and can remain true
  during deceleration with no request. The collision stage returns a
  displacement, not an action result, and still runs at zero speed for
  EVF processing. `movement_ground` returns a height only if support and
  handoff allow it. The camera receives the accepted actor position (or
  the old position when support rejects), not which branch ran.
  `lock_control(true)` clears speed and the facing seed and can idle the
  leader; unlocking does not publish an action. This reset is not
  specific to a new special owner: `Pal4VmContext::lock_player` uses it
  for script locks, and a traversal `Lock` event may immediately unlock
  after resetting. Conversely, the local leap branch zeros speed and
  updates the camera without that reset; the director's scene interaction
  poll exposes no claim result to the party update. The port's debug
  `control_mode` only changes field-foot visuals, not which movement
  handler runs.
  A faithful result needs to originate at a shared arbitration boundary
  before peek and collision: a consumed special update (restore without
  seek), an ordinary controller result (restore and seek), or neither.
  Merely exposing a port movement or reset flag would misclassify opposed
  directions, input-free deceleration, rejected steps and traversal/script
  resets. No such arbitration boundary exists in the current update path;
  adding it requires the port equivalents of the native movement and
  interaction claims rather than a new enum over existing outcomes.
  At the source level, `DefaultSceneManager::update` runs the director
  first, then fetches the active scene and ticks its entities. The
  director polls `interact_with_scene` only when it can start a script
  and is not doing the block's initial music evaluation. That call's
  `Option<String>` is a script dispatch value: a started reward or
  traversal and no interaction can all return `None`. The active
  scene's `PartyRoot` component runs later and has neither that decision
  nor the original climb attempt; the Q01 ladder exceptions are
  scripted examines, not a local climb controller. Nor is the local
  `LeapStep` an equivalent claim: the `Flying` branch already performs
  collision and landing queries before returning, while a completed
  landing can go back to `Walk` in the same call. The native dispatcher
  instead restores on an existing leap owner before its update and
  does not fall through to walk on the release tick.
  Passing an enum between the director and `PartyRoot` would therefore
  either report a decision after its side effects or require changing
  which updates run. A behavior-preserving implementation first needs
  explicit claims from the interaction and movement producers and a
  separation of leap ownership selection from its physics update;
  introducing a result type alone cannot supply those semantics.
  An engine pre-director phase is also too early. `CoreEngine::update`
  has polled devices then, but the PAL4 director has not yet established
  the effective field/camera clocks or processed menu input, including a
  possible leader change. The director can also run scripts and GOBs
  that change locks, actor state, or camera ownership before its
  interaction poll. A transition director can replace the active scene
  and bind its leader and lock during that same update, before the
  scene manager fetches the scene to tick. A meaningful claim made at
  the proposed early hook could therefore belong to the wrong scene,
  leader, or control state. A read-only early input snapshot could
  preserve controls, but it would not be a claim.

  A future PAL4-specific claim phase would need to use the current
  scene, leader, input and effective tick after those gates have settled,
  but before any interaction, climb, leap or ordinary movement side
  effects. Its contract should distinguish a special claim (restore
  without seeking and no ordinary fallthrough even if ownership ends),
  an ordinary claim (restore and seek even if movement is later
  rejected), and neither. Deterministic acceptance cases include a
  same-tick scene or leader replacement, menu/paused suppression,
  interaction competing with leap, leap ending on that tick, and a
  movement claim with no accepted displacement. Delivering that contract
  requires separating the existing producers' selection from execution;
  it is not a minimal scene-manager hook. The physical keyboard bindings
  are independent of this work and do not implement peek.

Both fixed-pivot and following keyboard input use the verified 200-degree/second
rate and positive-action precedence. At 125 ms and initial yaw 225 degrees,
retail produced 250 for the positive action or both actions, and 200 for the
negative action alone. Gamepad, mouse and wheel behavior is unchanged.
Fixed-pivot gamepad/mouse/wheel input remains gated pending its own native contract.

The session now owns the explicit current camera target as well as orbit
settings. Following-camera placement, presets, seeks and every script-camera
update publish the point actually used to compose the view. Fixed yaw
recomposes the live view around that point, preserving radius, native pitch
and native roll rather than applying stale gameplay offsets.
With nonzero roll, changing yaw can change eye height: with target `(10,20,30)`,
pitch 26, roll 30 and radius 538, retail's 225-to-250-degree yaw step moved
eye Y from `395.20776` to `451.44135`. The shared gameplay orbit records the
resulting eye offset. Turning an authored view does not apply the manual
height clamp.

Save snapshots restore the target with the exact camera matrix; controller
replacement keeps the same session state. Ordinary scene replacement clears
the old target. This replaces the VM's separate transient pose cache, so
script and party cameras no longer have different target ownership.
Unknown, nonfacing and degenerate views do not acquire a guessed pivot.
A rolled view also requires a recoverable native Euler basis.
Durable script locks, menus/dialogs and task11 input ownership suppress fixed
yaw without changing their locks or follow flags.

Focused regressions cover nonleader pivots, actual geometry versus stale
orbit settings, both yaw directions, JSON/runtime-snapshot restoration,
controller replacement, a rolled retail pose, invalid/unknown views and
input ownership.
All16 shared camera-related tests, PAL4-only all-target checks, formatting
and release build pass using the existing prebuilt native dependencies.

Release live checks pass Q/E direction, positive-action precedence, held and
released input, low-angle radius preservation, fixed views during leader
movement, leaders0/1 with nonmatching follow masks, save/load, controller
replacement, menu suppression, resuming leader following without an orbit
reset, and conservative unknown-target handling.
The original M08 four-controller trajectories still pass all20 samples each.
The original M15 four-shot callback and interrupted-camera replacement also
pass; an interrupted authored shot's nonleader target survives reload and
supports manual orbit without snapping to stale gameplay offsets. User-save
hashes remain unchanged and owned test slots/processes are removed.

Input validation uses actual party-controller updates: the existing agent
`time/step` delta drives director/VM tasks, not the scene's per-entity controller
clock. An idle paused view stays fixed, but a held manual input is not a
director-timed camera task. This slice does not change that pre-existing clock
boundary.

Native obstruction/distance optimization, mode0/5 environmental correction,
temporary mouse-peek lifetime and the M14 task11-14 compounds remain incomplete.
The floating-program census is unchanged.

## Controller control-lifetime prerequisites

The original dispatcher (`0x0059f4a5`, table`0x005a12e8`) identifies the
parameterless task12-14 operations used by all four M14/3 camera controllers:

- Task12 startup `0x005937b0` reselects the current preset and seeks the
  player. It resets manually adjusted orbit offsets, like task11's optional
  completion autoseek. It does not enable input or change camera following.
- Task13 startup `0x00594e80` selects input/system mode0, dispatches
  `show_scene_ui(false)` through`0x004bf7a0`, requests the input actor's
  `C01`, and calls the party follow setter`0x00441260(false)`. This clears
  all four follow flags.
- Task14 startup `0x00598e10` selects input/system mode1, dispatches
  `show_scene_ui(true)` and calls`0x00441260(true)`. Only the leader current
  at that point gets following enabled; the old mask is not restored.
- Each operation marks itself finished in startup. Common update
  `0x00594ee0` reports no remaining work after that flag is set; these are
  not extra-duration waits.

These are not interchangeable with script locking. Original `giPlayerLock`
(`0x005d2c60`, registered at`0x0045bfdc`) requests the current party leader's
`C01`, selects input mode0 and hides scene UI, but does not touch the follow
mask. `giPlayerUnLock` (`0x005d2cc0`, registration`0x0045c13c`) selects input
mode1, shows scene UI and updates the input actor's orientation bookkeeping;
it also leaves following unchanged.

The p7 party controller now implements the shared idle prerequisite when
explicitly control-locked: it clears residual locomotion speed and the
cached heading seed, and selects looping idle for the current leader only.
Previously its locked update simply returned, leaving a running animation
selected and retaining speed that could coast after unlock. Idle selection
happens at the lock call, not on every locked frame: a later script-selected
action must continue playing while control remains locked. Unlock itself
does not replace that action, and neither lock nor unlock changes the
camera-follow flags. Existing menu availability still handles the lock's
input/UI blocking.

The production controller compile test and a behavioral regression through
real native/p7 bridges pass. The latter covers all four leaders, invalid
leader indices, current-leader-only animation changes, residual motion,
locked scripted-animation ownership and unlock. PAL4-only all-target check
and release build pass with the existing prebuilt native dependencies.
Changed-file formatting passes; crate-wide formatting reports pre-existing
CRLF checkout files, which are left untouched.

Final-release checks pass both fixed-pivot leader cases and follow resumption,
all four leader/follow-mask combinations, all four original M08 camera
controllers with20 trajectory samples each, and the original M15 four-shot
callback including interrupted-target restoration. User-save hashes remain
unchanged; owned slots and processes are removed.

This does not admit a partial M14 program. All four original controller
programs also need stored controller state and rendered task15 activation;
`ctrl_flat02` additionally uses wait-mode2 for linked motion. Task12-14
execution must be integrated with those complete programs, not substituted
with script locks or enabled by parsing isolated task types. The floating
program/surface census remains unchanged.

## Object unregister/reactivation prerequisite

Original task15 startup (`0x00592d60`) resolves its named object, calls
manager unregister `0x0051c4f0`, and, for a nonzero control value, calls the
object's virtual activation setter at slot `0x9c` before manager registration
`0x0051c430`. Script `giSetObjectVisible` (`0x005d3790`, registration
`0x00461b7e`) uses the same unregister/set/register sequence, even when the
requested visibility already matches. Unregister itself calls the activation
setter with zero; it is not merely a rendering toggle.

Base activation `0x00599a70` updates the active field and stops owned sound.
Machine override `0x005a1990` also destroys both task groups and clears
their cursors. Activation can research a fresh group when the machine
`auto-touch` property is enabled. FLOAT override `0x0059ceb0` delegates to
that machine setter and additionally researches on activation for floating
`auto_touch`. Neither setter rewinds the transform or refunds research uses.
The machine and floating auto-touch properties are distinct.

The shared script-visibility path now cancels admitted mechanism groups,
scripted GOB movement and its wait token, linked/switch/boarding clocks,
owned motion sound and camera tasks. It clears rider ownership, keeps the
actual transform and remaining research count, and starts only authored
automatic motion/link programs. Re-enabling a manual program does not resume
its abandoned cursor. Repeated enable calls perform the same cancellation
and reactivation rather than silently keeping the old group.

Dynamic mesh registration stays attached once to the scene collision world;
its enabled-state filter removes hidden platforms from both dynamic contact
and the live actor floor caster. Re-enabling restores their existing mesh at
the current pose without stale rider deltas or duplicate collider entries.
The VM persists cancellation immediately. Legacy two-task motions also now
serialize an actual stopped pose: without it, cancellation cleared elapsed
time and a later restore incorrectly snapped the object to its initial pose.
Nonfinite stopped poses and inconsistent running/stopped records are rejected
without mutating the recipient.

All122 PAL4 library regressions pass, including original-asset tests for
manual/automatic linear, sequential and rollback programs, research-use
ownership, sound stop, scripted-motion wait release, cancelled-pose
round-trips and linked reactivation. Actual original M14 `trans02` and M15
fixed-surface meshes verify floor exclusion, reactivation and rider clearing.
PAL4-only all-target check, release build and touched-file formatting pass.
The final release also passes both Q04 two-leg automatic-machine cases
(including saved cursors and render admission), the original M15 C03 callback
with actual-mesh riding, and all four M08 camera programs with20 trajectory
samples each. User-save hashes are unchanged; owned saves and the game
process are removed.

This is the shared lifecycle prerequisite, not admission of rendered task15
programs. The narrow hidden-sentinel task15 gate remains unchanged. M14
controllers still need stored controller state, complete task12-14/input/UI
lifetimes and, for `ctrl_flat02`, wait-mode2 integration. No incomplete mixed
program is enabled and the floating census is unchanged.

## Stored motion activation

The original FLOAT store writer (`0x0059cf90`) is gated by `object-store`
at object offset `0x1a4`. Its type2 record saves active state from `0x184`
at record offset `0x14`, followed by position, rotation and remaining research
count. Reader `0x0059d0b0` restores activation through the virtual setter,
then pose and count. Machine type5 writer `0x005a1e30` and reader `0x005a2090`
also carry the active field at record offset `0x14`, along with pose, count
and additional animation/controller state. These records establish stored
activation, not general support for serializing arbitrary running task groups.

Supported stored motion snapshots now retain native activation and rendering
visibility independently. Previously only the pose/cursor was saved: disabling
a stored platform cancelled it correctly, but reload could make it visible and
collidable again. A hidden-but-active object must also remain distinct from an
inactive one, as in the existing `giGetVisibleObject` contract.

The established scoped task snapshots still resume their exact supported
cursors. Restore validates the entire motion before publishing either saved
activation or rendering state. It writes the resulting state directly rather
than calling script visibility and thereby cancelling the restored group or
consuming another research use. Saved progress takes precedence over fresh
auto-touch startup; rejected records keep the fresh scene state. Successful
restore clears old rider ownership, and an inactive entity does not acquire a
replacement movement sound. Nonstored programs remain fresh on scene load.
The motion-record schema gains required `active` and `visible` booleans; old
save migration is not provided.

All122 PAL4 library regressions pass with original assets. Extended stored
reactivation coverage includes legacy translation, rotation doors, linear,
rollback and sequential programs, persistent-state JSON, finite research,
inactive and active-hidden states, explicit later activation, and atomic
rejection without changing activation, pose or cursor. PAL4-only all-target
check, release build, touched-file formatting and whitespace checks pass.

The final release passes six original cases: M07/6 `dy`, M08/1 `door01`,
M14/3 `trans01` and `trans02`, M15/1 `JPuzzleA01`, and Q04/Q04H `MO001`.
Each retains inactive, active-hidden and active-visible cancelled states through
stepping and repeated save/load, including pose and research count. The M14
rollback/sequential programs and Q04 automatic machine also resume saved active
cursors and continue moving. Relocating the original M15 mesh away from static
floors verifies the real p7 controller can walk on an active saved platform,
but cannot move using that floor after an inactive reload. This uses an
authenticated ephemeral-port agent instance verified through `/v1/info`; PNG
readback passes. User-save hashes remain unchanged, and the owned process,
discovery credentials and slots96/97 are removed.

Rendered task15 admission and stored mixed-controller state are still separate
unfinished work. No whole-program gate or floating census changes here.

## Rendered activation target operation

The shared task15 target operation now accepts already-admitted FLOAT motion
meshes as well as the existing hidden sentinels. Both the motion render gate
and completed floating collision registration are required, and eligibility
is rechecked at dispatch. Missing targets, fixed surfaces without an admitted
motion, obstacle/effect objects and incomplete mixed programs remain rejected.
Timer dependencies are resolved after all object meshes are registered, so
eligibility cannot depend on the target's order in the GOB.

Rendered targets use the same unregister/cancel/activate lifecycle established
for `giSetObjectVisible`: disabling removes floor participation, clears rider
ownership, releases sound and completes cancelled scripted-movement waiters.
Enabling, including repeated enabling, cancels old groups without rewinding
the current pose and starts only authored automatic groups. Dispatch persists
the resulting supported motion state immediately. Hidden-sentinel activation
still preserves its independent rendering visibility.

Original M14/3 `ctrl_trans02` and `ctrl_trans08` supply the tested task15 target
names (`trans02` and `trans08`); their complete programs were still gated at
this stage (implemented below under "M14 transport-button controllers").
An original M03 timer with its target replaced only in the regression fixture
checks guarded dispatch and startup completion. Original DFF geometry tests
verify that target deactivation removes both floating and general floor hits,
clears the rider, and repeated activation restores the same surface and pose.

All123 PAL4 regressions, scoped all-target checks, release build and touched-file
formatting pass. The isolated final release repeats the six stored-activation
cases above, active-cursor continuation, actual p7 floor movement and PNG
readback. Original M03/3 `calMst` also fires once through the common operation
and leaves its sentinel active but unrendered. User-save hashes are unchanged;
the owned process, discovery credentials and slots96/97 are removed.

This completes a target-operation prerequisite, not another native controller
program. Every remaining task15 source in the surveyed mechanism corpus is a
mixed program: M07 needs quake/effects; M14 needs camera/control lifetimes or
finite per-leg audio and rendered wall lifetimes; M17 needs effect targets and
waiting scripts. General stored controller state and complete source-program
execution remain unfinished. The floating motion census remains71.

## Group-relative two-leg machines

The complete M20/1 `MO001` / `MO003` and M20/1Y `MO002` / `MO004`
programs are now admitted. Each pair is the two leaves of an entrance door.
These are manual, unlimited, nonstored, nonrepeating machines with exactly
task16 followed by two task0 movements. They are not task6 rollback programs:
the closing leg is explicitly authored, with its own group-relative delay.

Original readiness `0x005ebea0-0x005ebeee` distinguishes wait modes:

- Mode1 with a predecessor requires predecessor state4 and a delay strictly
  greater than the authored value (`0x005ebed4`). Retail compares the
  unrounded difference of the two stored clocks (`0x005ebeda`–`0x005ebee0`).
  Without a predecessor, mode1 takes the same inclusive branch as mode2
  (`0x005ebeb5`–`0x005ebed0`). Transport, flat platform and quake
  saves validate started tasks using the same boundary as runtime readiness.
- Mode2 instead compares the waiting clock at task+`0x1c` against its authored
  delay at `0x10`, accepting equality (`0x005ebebc-0x005ebed0`). It neither
  waits for nor subtracts the predecessor's completion time.
- Group update `0x005ec0b0` advances each waiting task's clock from the first
  update after activation. Starting a task and updating its movement remain
  separate ticks; group settlement and task destruction occur on a later
  update after all tasks have finished.

Both leaves in block1 reset and begin opening on the first update, taking
three seconds to reach their authored open positions. Closing starts at
group time6 seconds, not six seconds after opening finishes. Block1Y instead
starts reset/opening at group time1 second and closing at time7 seconds.
The same-tick task16 reset precedes the movement's capture of its actual
starting pose. Closing captures the actual open pose and takes three seconds.

`MO001` and `MO002` start one owned `WC001` loop when the first movement
starts, not when the machine is touched or while its initial delay elapses.
The native movement startup at `0x0059525f` owns its sound handle; movement
completion `0x00595300` does not stop that handle. Task destruction
`0x00595010`, reached by group cleanup `0x005ec190`, does. The loop therefore
survives the open hold and the silent second leg until group cleanup.
Cancellation/unload stops it, and an already-busy touch cannot restart it.
`MO003` and `MO004` are silent companion leaves.

Admission remains deliberately bounded: uniform mode2, the complete
`(16,0,0)` shape, no storage/automatic repeat/clipping/effects, and at most
one first-leg sound with count`-1`. Finite sound counts, a sounded second
leg, mixed wait modes and all mixed camera/activation controllers remain
gated. Existing automatic Q04 mode1 machines and floating programs retain
their established scheduling and admission.

All126 PAL4 regressions pass with original assets. New tests cover inclusive
group-relative starts independent of another running task, all four original
leaf trajectories and open holds, per-tick cursor/pose reconstruction,
nonautomatic startup, delayed sound ownership, busy-touch suppression,
pause/resume, settlement/cancellation and unsupported metadata. The scoped
all-target checks, release build and touched-file formatting pass.

The isolated final release executes original M20 `func1002` and `func1003`
through their EVF entrance triggers, with both `giGOMTouch` calls verified in
VM trace. Both leaves open in opposite directions; block1Y preserves its
one-second initial delay and does not play audio early. Simulation pause
holds both poses. Saving mid-opening does not store these nonstored
machines; reload restores their initial poses without replaying the old
loop, and another original trigger can start them again. Both original
callbacks subsequently transition to Q06. The full authored closing
trajectories are verified by the original-asset regressions; these entrance
scripts leave the scene before closing finishes. Authenticated discovery and
PNG readback pass, user-save hashes are unchanged, and the owned process,
discovery credentials and slots96/97 are removed.

This adds four complete nonfloating machine programs and the wait-mode2
scheduling prerequisite; the floating motion census remains71. M14
controllers still need complete camera/input/UI/save lifetimes. Inspection
of the full M14/3 GOB also confirms `wallA` / `wallD` are kind8 effect objects
using `H_187`, not ordinary missing static meshes or hidden sentinels. Their
effect lifetimes must be implemented before admitting the flat-platform
activation programs.

### Independent activation and rendering for stored fixed landings

Stored empty FLOAT surfaces now preserve native activation and rendering
visibility independently, matching the supported moving-platform snapshots.
The earlier fixed-surface record conflated both under `visible`, although
the native type2 `valVisible` field reads activation. The engine record now
requires separate `active` and `visible` flags alongside position and Euler
rotation.

Restore validates the supported registered surface and finite pose before
publishing any transform or flags. It rebuilds orientation with authored
scale, restores activation/enabled state separately from rendering, and
clears stale rider ownership only for that surface. Invalid records leave
pose, flags and existing rider ownership unchanged. Restoration applies
state directly rather than invoking script visibility/activation setters.

Activation governs general floor participation: an active-hidden landing
still supplies a floor, while an inactive-visible landing does not. Floating
rider selection additionally requires rendering visibility. This preserves
the existing distinction between general floor queries and rider ownership;
it does not introduce a new visibility policy.

The original-mesh regression first reproduced the conflation, then passed all
four flag combinations for all 22 stored M15 landings through full persistent
JSON, including authored orientation/scale, actual collider contact, stale
rider cleanup and atomic invalid-pose rejection. All 126 PAL4 tests, scoped
all-target checks, release build, formatting and whitespace checks pass.
An authenticated isolated release verifies both M15/1 `JPuzzleA02` and M15/2
`JPuzzleH_2` across all four combinations, translated poses, stepping and
repeated save/reload. Relocated H2 also verifies actual p7-controlled actor
movement against active-visible, active-hidden, inactive-visible and
inactive-hidden floors. PNG readback passes; the owned process, discovery
credentials and slots96/97 are removed, with user-save hashes unchanged.
No additional controller or floating-motion programs are admitted.

### Native additive camera-distance control

The original `giCameraCtrlDist` wrapper (`0x005d21e0`) masks its Boolean
argument to the low byte and delegates to `0x005e9f30`. That operation adds
the requested delta to camera+0x48; it does not set an absolute distance.
The setter (`0x005e8ef0`) clamps the resulting distance to 5..45000.
The Boolean is an anchor selector, not an instant/tween flag:
`0x005e93b0`, branching at `0x005e94c6`, preserves the look-at point and
moves the eye when true, or preserves the eye and moves the look-at point
along the existing view direction when false. Neither branch starts a tween.
The distance getter (`0x005d2250`) reads camera+0x48 directly.

`giCameraCtrlDist` now performs that additive operation against the owned
camera target, preserves the orientation matrix, and updates the shared
target/orbit used by gameplay and saves. `giCameraGetDist` now measures
distance to that target instead of always measuring distance to the party
leader, which was incorrect for fixed or detached scripted views. Before
a target has been established, the existing leader-anchor fallback remains.
The operation does not cancel a running camera task, change its generation,
or modify script locks, follow masks or the selected preset. Subsequent
following/task updates retain their existing ownership.

Vertical views retain their nonzero height and zero horizontal orbit radius
through JSON and controller composition; a completely zero-length orbit is
still rejected. Invalid deltas, nonfinite geometry and coincident eye/target
records are rejected before mutating the camera or persistent state.

The focused regressions exercise both anchors, positive/negative deltas and
both clamps against all four original M08 `viewfloor` / `restoreMode5`
camera geometries, using a deliberately distant party leader. They verify
orientation preservation, saved target/orbit reconstruction, unchanged
preset/follow state, vertical views and atomic rejection. All 128 PAL4
tests, scoped all-target checks, release build, formatting and whitespace
checks pass. This does not claim a new original gameplay callback route:
the inspected M01-M20 and Q01-Q29 main modules contain no direct call to
this syscall. No arbitrary script-evaluation endpoint or validation-only
game script was added.

The YPR/YPRD control syscalls and the separate 1200/1800 clipping-distance
selector (`0x005cc2f0`) are implemented below. The complete M14 transport
controller subset is implemented below; other mixed groups remain gated.
Camera obstruction/environmental correction remains unfinished.

### Native 1200/1800 camera clipping-distance selector (`0x005cc2f0`)

The original System Setting `SettingWindow1` clip toggle (`BtnClip1`/`BtnClip2`,
`gameplay_setting(3)`) calls `0x005cc2f0` (`0x48166c`) and is also reapplied on
scene/config init (`0x5cc1e5`, `0x5cc2e5`). When `clip_distance != 0` (near,
default `1`), `0x005cc2f0` selects `1200.0` (`0x44960000`); when
`clip_distance == 0` (far), it selects `1800.0` (`0x44e10000`), updating both
the RenderWare clip distance (`0x6629e0`) and the squared scene-cull cutoff
(`0x63c6c0`).

`VulkanRenderObject::CameraClip` now stores `distance` in a `Cell<f32>` so
`StaticMeshComponent::update_camera_clip_distance` and
`SkinnedMeshComponent::update_camera_clip_distance` update already-clipped
meshes live without enabling clipping on non-clipped meshes. `Pal4Scene` tracks
its applied cutoff and `Pal4Director::update` syncs it from
`Pal4PersistentState::camera_clip_distance()` (`1200.0` / `1800.0`), covering
both live System Menu toggles and loaded saves. Vulkan `draw_frame_tests`,
`static_mesh` tests, and `openpal4::platforms` tests verify live 1200↔1800
switching.

### Native additive camera YPR / YPRD control and angular readback

The original `giCameraCtrlYPR` (`0x005d21b0`) and `giCameraCtrlYPRD`
(`0x005d2210`) wrappers mask their Boolean anchor flag to the low byte and
delegate to `0x005e9ef0` / `0x005e9f50`, adding the requested angle (and
optional distance) deltas to camera+0x3c/0x40/0x44(/0x48). The setters
(`0x005e9040`, `0x005e9120`) wrap each degree angle into `[0, 360)` and clamp
distance to `5..45000` (matching `0x005e8ef0`), then rebuild the RenderWare
camera basis in `0x005e93b0` via `RwMatrixRotate` (`0x0069b1e0`/`0x0069af10`):
row-vector `R_rw(X, pitch) * R_rw(Y, yaw) * R_rw(Z, roll)`, whose column-vector
transpose is `R(Z, roll) * R(Y, yaw) * R(X, pitch)` with Radiance camera
columns `(-right_rw, up_rw, -at_rw)`. Branching at `0x005e94c6` keeps the
look-at target when `keep_target` is true (`eye = target - at_rw * dist`) or
keeps the eye when false (`target = eye + at_rw * dist`). The getters
`giCameraGetYaw/Pitch/Roll` (`0x005d2260`/`0x005d2270`/`0x005d2280`) read
camera+0x3c/0x40/0x44 directly.

`giCameraCtrlYPR`, `giCameraCtrlYPRD`, and `camera_euler_deg` now follow this
exact native basis and inverse decomposition (including gimbal poles at
`yaw = 90°/270°` and rolled cameras), update the shared target/orbit without
cancelling camera tasks or modifying locks/follow/presets, and atomically
reject nonfinite inputs or coincident eye/target geometry. Focused unit tests
and ignored original-asset tests across all four M08 `viewfloor` /
`restoreMode5` `.cam` geometries pass.

### Native animation repeat counts & `giObjectDoAction` / GOB `ACTION` lifecycle

Disassembly of local `pal4_dump.exe` verified the exact repeat-count, hold,
and wait semantics across all three PAL4 animation lifecycles:

- **Actor `DoAction` (`giPlayerDoAction` `0x005df380`, `giPlayerCurrentDoAction`
  `0x005df7f0`, `giNpcDoAction` `0x005e2590`, task update `0x005df5f0`):**
  `play_times > 0` plays `play_times` full cycles before completing;
  `play_times == -1` pauses when the `"hold"` animation event fires (and
  completes the sync wait on hold); `play_times == 0` (or `< -1`) loops
  indefinitely. The 4th `bool` parameter (`sync`) blocks script execution until
  completion when nonzero on finite or `-1` actions.
- **Object `DoAction` (`giObjectDoAction` `0x005e5e30`, task update
  `0x005e6060`):** signature is `(object, action, play_times: int, sync: bool)`.
  `play_times > 0` plays `play_times` cycles, then snaps back to `t = 0.0` and
  stops/pauses; `play_times == -1` plays 1 cycle and holds on the final
  keyframe; `play_times == 0` (or `< -1`) loops indefinitely. `sync != 0`
  yields until completion for finite and `-1` clips.
- **GOB `ACTION` props (`0x0059a090` / `0x00599d50`):** `action-play-times`
  defaults to `0`, and any `<= 0` loops indefinitely. A positive count plays
  `play_times` cycles and then either holds on the final keyframe
  (`action-holding-end != 0`) or snaps back to `t = 0.0` and pauses
  (`action-holding-end == 0`).

`ArmatureComponent` now tracks `animation_repeat_count` (`set_repeat_count`),
and frame-driven armatures cleanly snap to `t = 0.0` and clear their bone
tracks when `hold_end == false` so engine-ticked bones do not replay. Focused
unit tests in `skinned_mesh_tests.rs` and `actor.rs` cover finite repeats,
`hold_end`, frame-driven reset, and script-flag mapping.

### Native loading screen timing & progress milestones

Disassembly of local `pal4_dump.exe` verified `PAL4_GameState_Loading`
(vtable `0x00849614`, state ID `6`) and `LoadingUI` (`0x00453b20` /
`SetProgress` `0x00453d20`):

- **Zero post-load hold:** `PAL4_GameState_Loading::Enter` (`0x0058e5a0`)
  shows `LoadingUI` at progress `0.0`. `Update` (`0x0058e8d0`) runs
  `LoadTerrainAndBase` (`0x005185e0`), `LoadGameplayData` (`0x00518eb0`), and
  `PostLoad` (`0x00519500`) — or `SaveManager::Load` (`0x005cbcd0`) — and then
  **immediately** calls `GameStateManager::SwitchState(1, 0)` (`0x005b5820`)
  with no minimum hold timer. `Leave` (`0x0058e990`) immediately hides
  `LoadingUI`.
- **Direct milestone progress:** `PAL4_DrawLoadingProgress(float)`
  (`0x0051a6b0`) passes each milestone directly to `LoadingUI::SetProgress`
  (`0x00453d20`) and presents a frame inline — no synthetic creep and no
  exponential easing lag. Native milestones across `0x005185e0` /
  `0x00518eb0`: `0.00` start, `0.10` reset, `0.20` BSP, `0.30`
  fog/sky/cloud/clip, `0.35` `_floor`, `0.40` `_wall`, `0.50` navMesh,
  `0.55` players, `0.60` NPCs, `0.65` GOBs, `0.70` monsters, `0.75` EVF,
  `0.80` emitters, `0.82..0.90` post-load attach, `0.95` leader/camera,
  `0.98` scene script, `1.00` complete.

`Pal4TransitionDirector` (`transition.rs`) and `loading_overlay.p7` now remove
the invented `MIN_HOLD_SECS` / `HOLD_DT_CAP` / `PROGRESS_CREEP_*` delays,
align `Pal4SceneLoader::stage_fraction` (`scene.rs`) to the native milestones
(`0.10` init, `0.20`, `0.30`, `0.40`, `0.60`, `0.75`, `0.90`, `1.00`), paint
the `1.0` completion frame once before handing off immediately, and preserve
headless `PAINT_TIMEOUT_SECS` fallback, silent mode, and save-load rollback
ordering.

### Native script progression (`giAddPrescription` & `giAddPlayerFavor`)

Disassembly of local `pal4_dump.exe` verified the remaining script progression
handlers:

- **`giAddPrescription(int prescription_id, bool notify)` (`0x005d7780`):**
  validates `prescription_id` against the `Prescription` catalog (`0x004e2240`)
  and returns early if absent; unlocks `prescription_id` in persistent state
  (`0x004c5ee0`); when `notify != 0`, concatenates `StringTable[122]` (`0x7a`)
  with the recipe name, displays the 1.0s reward notice (`0x004ab5e0`), and
  plays `WA06.wav`. Wired via `Reward::Prescription(id)` in `rewards.rs` and
  `scripting/party.rs::add_prescription`.
- **`giAddPlayerFavor(int player_id, int favor_id, int favor_value)`
  (`0x005d79d0`):** resolves both players (`0 <= id < 4`), adds `favor_value`
  to `src->favor[dst->role_index]` (`[src + dst_idx*4 + 0xa38]`), and clamps
  values below `0` to `0`. Persisted in `PlayerState::favor: [i32; 4]` through
  save/load (`states/persistent_state.rs`) and wired in
  `scripting/party.rs::add_player_favor`.

### Native inventory & equipment sound cues

Disassembly of `EquipWindow` and `PropertyWindow` `PlaySound` (`0x004abd30`)
calls in local `pal4_dump.exe` verified the inventory action sound cues:

- **Property use (`0x0047293d`):** `WD001.WAV` (already queued in
  `menu_state.rs::use_item_in_category`).
- **Earth-pearl (`3067`) activation (`0x004735e3`):** `WA43.wav` (already
  queued in `session.rs::request_earth_ball_in_category`).
- **Equip (`0x0044f9c1`) & Unequip (`0x00452536`):** `wa13.wav` (queued as
  `WA13` in `menu_state.rs::equip` and `menu_state.rs::unequip`).
- **Property (`0x0047342d`) & Equipment (`0x0044fbea`) Discard:** `wa07.wav`
  (queued as `WA07` in `menu_state.rs::discard`).

Dead invented status strings (`feedback`) in `game_menu.p7` were removed.

### M14 transport-button controllers

The complete original M14/3 `ctrl_trans02` and `ctrl_trans08` programs now
execute their seven authored tasks, `[13,16,0,11,15,12,14]`. This supersedes
the earlier gating notes for these two controllers only. `ctrl_flat01`,
`ctrl_flat02` and other effect/script/mixed-wait groups remain unsupported;
individual recognized tasks never admit a partial program.

The manual FLOAT controllers retain their stored, single-use research
count. Source mesh registration, the complete registered motion target,
an available WAV and a supported sole-record camera file are checked
before consumption. Physical F interaction uses the existing nearest,
range, height, visibility and activation gates; named interaction and
scripted GOB touch share the same controller runtime and busy/count guards.
Duplicate starts cannot consume the other button during a pending group.

All tasks use the existing strict predecessor-completion clocks, with
separate startup/update ticks and deferred group settlement. The whole
controller, including its camera, uses real time. Task16 applies only on
startup: `ctrl_trans08` starts five units above its initial GOB pose before
its 1.2-second depression. `ctrl_trans02` depresses four units. Task0's
`we016` loop belongs to the group through camera/return waits and is stopped
on settlement, global sound-stop, cancellation or destruction.

Task13 idles/clears the current actor's momentum, clears every follow flag
and acquires scoped player/menu/camera input ownership, without rewriting
the durable script lock. Task11 uses the three-second original
`viewTran02`/`viewTran08` orbit and cached direction vectors. Their internal
record names are `viewTrans02`/`viewTrans08`, not the filenames. Task15
activates `trans02`/`trans08` once after that shot completes. After the
strict 1.5-second delay, task12 reselects the current preset and seeks the
leader; task14 enables following for the then-current leader and releases
only this group's input lease, not an independent script lock.

Saved progress includes the consumed count, independent activation and
render flags, full source pose, all seven clocks, captured movement start
and captured orbit. Restore validates the record before mutation, restores
the scoped input/sound lifetimes and resumes without replaying task13,
camera capture or an already-started task15. The normal runtime snapshot
then restores the exact saved camera/target and script lock. Cancellation,
reactivation and transform reset do not refund research. VM-owned cleanup
uses the captured scene key and does not clear a newer input owner or
invent restoration of the pre-task13 follow mask.

All 132 PAL4 tests pass with original assets. New regressions cover both
complete GOB arrays (including their repeated task names), every JSON
cursor, malformed-record atomic rejection, original DFF collision,
physical interaction gates and input/sound cleanup. Scoped all-target
checks, release build, formatting and whitespace checks pass. An isolated,
authenticated ephemeral-port release instance verifies both named programs,
original camera trajectories, pending/count/busy guards, preset restoration,
both script-lock values, five forced-save/resume stages per controller and
current-leader selection after a mid-shot reload. Actual rendered M14 F
interaction also completes the program after the original music setup
settles. Owned slots96/97, process and discovery credentials are removed;
pre-existing user-save hashes are unchanged.

### Item-controller groundwork and full-callback admission

The remaining activation census is not just a collection of task15 target
toggles. M17/5 `blue`, `red` and `yellow` have complete `[15,15,15,2]`
programs: consume three properties3252,3250 and3251 respectively, activate
the corresponding three `*Ball01..03` rendered generic objects, and wait
according to the authored flag on original `func7001`. Their sources are nonstored, manual, nonrepeating
and single-use per scene visit; the nine sphere targets are stored.

`item_activation.rs` supplies this bounded program's strict clocks, atomic
item checks, native item feedback and consumption, physical/named/scripted
dispatch, cancellation without count refunds and an independent script
context. Task15 completes during startup; task2 queues its callback at
startup and finishes on its next update because the bare status key does
not match the qualified context. A blocked dispatch still settles without
refunding the items. Generic AngelScript continuations are not serializable: saves
are explicitly rejected before capture/publication while such a program
or its callback is running. The agent reports409 rather than claiming the
save succeeded. This does not change forced saves for existing controllers.

Native machine touch `0x005a1400` calls condition checker `0x005a1a00`
before decrementing its positive research count. The checker verifies all
inventory entries before deleting any. Failed conditions use game
string247; successful consumption uses249, including item name and count.
Strings248/250 are the unknown-item fallbacks. The bounded implementation
requires a catalogued property, so it never consumes an unidentified item.
The condition array's final empty `machine-tasks` sentinel is not another
condition.

The nine rendered targets now have a separate, narrowly admitted stored
generic activation path. Admission requires their real indexed models
and safe generic metadata; empty/failed-load placeholders do not qualify.
`static_activations` stores activation, rendering visibility and the full
local pose independently. Validated restore bypasses ordinary enable/reset,
preserving pose and hidden-active states. It does not broaden admission
to collidable generics, effects or arbitrary stored objects.

**The bounded M17 sources are admitted with their complete dependencies.**
Callback integration, reload and physical exit acceptance are described below.
An earlier release prototype
successfully exercised item checks, ordered sphere registration, physical
F and the original waited script, but auditing its final callback exposed
an unsupported `giGOMTouch("MO002")`. Treating the callback's return as
proof that the puzzle completed would be incorrect. The full audit found:

- `mark01`, `mark02`, `mark03` are stored EFFECT8 objects using `H_168`,
  not hidden generic flag sentinels. The bounded world-effect host below
  now renders them; they were originally skipped.
- `MO002` is a stored MACHINE with `[16,20,0,21]`: initialize its pose,
  start a22-second quake (amplitude15, frequency55), move upward from
  Y168.4 to448.4 over15 seconds with looping `wc001`, then stop the
  quake after a0.2-second predecessor-relative delay.
- The callback also hides `move1..8`, `JA01`, `JA02` and `mark` through
  the existing script lifecycle and runs its original camera sequence.
  The bounded object-blend implementation below now interpolates model opacity.

Admission and startup require all sphere/effect/model targets, native model
color support, the original camera records and an admitted complete `MO002`
program before any inventory mutation. Missing or unsupported dependencies
still make named interaction return409 and prevent physical/scripted touches
from consuming items or partially solving the puzzle. The temporary
exit-acceptance gate was removed only after the puzzle-to-exit check below.

Read-only native quake research identifies task20 startup `0x00593890`,
task21 startup `0x00593c70`, camera configuration `0x005e9240`, enable/stop
`0x005e9270` and update `0x005e9570`. The initial interpretation of camera
offset `+0x78` as distance was incorrect: tracing view recomposition
`0x005e93b0` identifies it as target world-Y; distance is at `+0x48`.
The verified standalone implementation is described below.

M07/4 `MO004/MO005` also require task20 and actual dust effects.
M14/3 `ctrl_flat01/02` require actual effect-wall removal, finite sound
counts, linked platform completion and a mixed wait-mode program. These
families remain gated; this work does not mark the activation-controller
milestone complete.

Groundwork validation, before callback admission: all215 scoped-feature
shared-library tests pass, including the
original asset fixtures and independent VM task-context regression. Scoped
all-target checks, release build, formatting and whitespace checks pass.
The final authenticated release verifies all three complete-program gates
with surplus inventory, physical F refusal without consumption, ordinary
save availability and all nine targets' independent activation/visibility/
pose restoration. Owned process, discovery credentials and slots96/97 are
removed; pre-existing user-save hashes are unchanged.

### Standalone native camera-quake controllers

`camera_quake.rs` now admits the complete original M19/2 manual,
nonstored, unlimited, nonrepeating programs: `MO006` contains only
task20 (duration1200, amplitude20, frequency1), and `MO009` contains
only task21. Named interaction, physical F and scripted GOM touch share
the same preflight and source clock. Mixed, stored, clipped, automatic,
item-conditioned and collidable source programs remain gated by this
selector. The complete stored M17 lift is admitted separately below;
the M07 activation programs remain gated.

Native task20's constructor `0x00593830` installs vtable `0x00849790`,
not the preceding word at `0x0084978c`. Startup `0x00593890`
configures and enables the global camera quake. Task21 startup
`0x00593c70` disables it. The task-group caller `0x005ec0b0` ignores
the update methods' return values and checks their separate completion
slot, `0x00594650` forwarding to `0x005ebef0`. Consequently the source
tasks settle on their authored `EXPT_TIME` (3 and1 seconds), **not**
on their first update or after the1200-second quake. Zero expected time
still requires the first update, and the group settles on the next tick.
With no predecessor, native wait modes1 and2 both use inclusive
group-relative readiness; predecessor-relative mode1 remains strict.

Camera manager `+0x74/+0x78/+0x7c` holds the target;
`+0x68/+0x6c/+0x70` holds the eye. Update `0x005e9570` changes target world-Y:

```
phase += dt * frequency
height = base_height
       + ((rand() % 100) * 0.01 + sin(phase))
         * (1 - elapsed / duration) * 0.5 * amplitude
```

Frequency is radians per second, not Hertz. View recomposition
`0x005e93b0(1)` keeps the distance and orientation and translates the eye
by the same world-Y delta. This is neither radial zoom nor independent
XYZ jitter. The runtime preserves orbit parameters, camera mode, per-player
follow flags and input ownership. The p7 follow-camera target bridge
reapplies the held sample after ordinary camera composition, without
advancing phase or drawing another random value.

Natural expiry applies the captured base height on its final sample.
Explicit stop merely captures the current target height and disables
the quake: it does not explicitly rewind the view. A fixed camera stays
there; ordinary following/shot camera updates can subsequently move it.
Replacement captures the current target height. Source-group completion,
reset, disable and unload cancel source clocks, not the global quake;
entering a new block clears it. Quake duration does not own input or
report a1200-second running script.

Saves retain enabled state, parameters, captured/current heights, elapsed
time, phase, the held-sample marker and the quake-local random stream.
The final sample survives p7 composition and paused frames, then releases
ordinary following on the next advancing simulation tick. The nonstored
source clocks reset on a fresh scene instance. Snapshot restoration carries
this record across block initialization and restores it after the exact
camera pose/target, without replaying task20. Invalid records are not
installed. Pause and open menus freeze time and random draws. The local
stream uses the original `0x006751e8` wrapping recurrence
`state = state * 0x343fd + 0x269ec3`, returning
`(state >> 16) & 0x7fff`; it does not reproduce the original whole-game
random-call ordering. Formula evaluation uses f64 with f32 saved fields,
not an x87 emulator, so pixel/bit-exact native replay is not claimed.

Validation: all222 scoped-feature shared tests pass, including original
M19 source metadata, physical routing/reset/disable, source clocks,
formula samples, held follow-camera composition, malformed-record rejection
and deterministic save continuation. Scoped all-target checks, release,
formatting and whitespace checks pass. An authenticated owned release
verifies native vertical translation with unchanged zoom/orbit/control
state, pause, complete-program rejection, named start/stop, exact saved
phase/random continuation, replacement, physical-F stop, fixed-camera
expiry and the following camera's held final sample/release. The M17
complete-program and nine-target restoration regression also passes.
Owned processes, discovery credentials and slots96/97 are removed;
pre-existing user-save hashes are unchanged. The activation milestone
still requires real stored world effects; the complete M17 lift is
implemented below.

### Complete stored M17 quake lift

`quake_motion.rs` admits the entire original M17/5 `MO002` program,
not a movement-only projection with its quake tasks removed. This is a
stored, manual, nonrepeating, unlimited MACHINE using model `F`,
flags `[1,1,0]`, `CLIP=0` and `CAMERA_COLLIDE=1`. The guarded parser
requires the complete ordered `[16,20,0,21]` task list and rejects
unsupported metadata, inventory conditions, movement effects and
non-looping movement sound semantics.

All four tasks use predecessor-relative wait mode1:

| Task | Original behavior |
| ---- | ----------------- |
| 16 | Apply the authored initial pose, preserving the current scale. |
| 20 | Start the global quake: duration22, amplitude15, frequency55. |
| 0 | Capture the current position, then move from Y168.4 to448.4 over15 seconds with owned looping `wc001`. |
| 21 | Stop the quake after the movement finishes and its strict0.2-second predecessor delay passes. |

The first task has no predecessor and therefore uses inclusive
group-relative readiness. Startup and first update remain separate,
including the zero-duration tasks; group settlement is another tick.
Movement captures its starting position at its own startup, not at
source interaction. Audio starts only with movement and stops at
movement completion, before the delayed quake stop and group settlement.
Task16 reapplies its pose only on a new run, never when restoring a saved
cursor; scale extraction uses wider intermediate arithmetic so small or
large finite scales do not introduce nonfinite components.

The program reuses `ObjectMotion` for scene registration, independent
activation/rendering state, owned audio, stored progress, enable/reset
cancellation and unload cleanup. Scripted GOM touch and the named
automation controller route use the same camera preflight and busy gate.
This does not add a physical-F interaction for the lift: the original
puzzle starts it from its callback. It is a MACHINE, not a floating rider
platform, and takes no player-input or camera-follow lease.

Saves retain all four task clocks/phases/finish times, the movement's
captured start, current complete pose, unlimited count and independent
activation/visibility. Invalid saved clocks, captures and poses are
rejected before mutation. The separately saved global camera quake
continues its own phase and random stream; restoring the lift does not
replay task16, task20 or task21. Reset/disable cancel the source and its
owned sound without inventing a global quake-stop task. An ordinary
block load still clears the global effect. Group movement follows the
existing object-motion time scale; camera quake uses effective real time.

Validation: all226 scoped-feature shared tests pass, including the
original complete M17 program saved/restored before every quarter-second
update, strict startup/stop/audio windows, malformed cursor rejection,
cancellation and scale preservation. Scoped all-target checks, release,
formatting and whitespace checks pass. An authenticated owned release
verifies all nine task-state transitions, exact save/resume at each
transition and mid-movement, independent camera continuation, the actual
`wc001` start/stop logs, hidden-active progression, inactive-visible
refusal, unlimited retrigger and scene-load clearing. Standalone M19
quake/follow/physical-F and M17 item-gate/nine-target restoration release
regressions also pass. Owned processes, discovery credentials and
slots96/97 are removed; pre-existing user-save hashes are unchanged.

The M17 item sources remain fail-closed before consumption: real stored
EFFECT8 `mark01..03` using `H_168` are still missing. Named lift execution
and controller save/resume are not verification of the full original
`func7001` puzzle exit; that callback remains blocked on those effects.

### Effect definitions: decoded, not yet admitted for playback

`fileformats::pal4::eft::EftFile` now decodes original `.eft` files
using the existing `Pal4Node` / typed-property representation. The
supported little-endian header is `[1,1]`, followed by one root tree,
matching the observed `Pal4NodeSection` variant. Other header pairs
remain rejected rather than assuming either word counts roots. Each node
has a sized name, typed-property count/list, then child count/list.
Properties use tags1/2/3 for signed integer, float32 and sized byte string.
Strings retain their original bytes; JSON inspection decodes GBK.
Nested effects, repeated node/property names and list order are preserved.
The decoder bounds counts and string lengths by remaining input, limits
nesting, and rejects unsupported headers/tags, truncation and trailing
bytes. It does not interpret unsupported task or render classes.

`pal4_data_inspect` now prints complete JSON for `.eft` archive entries;
`--hex-offset` retains its existing raw-byte inspection behavior:

```powershell
cargo run -p pal4_data_inspect -- --archive "F:\PAL4\gamedata\Effect.cpk" --entry "script\H_168.eft"
```

In the inspected original assets, all499 scripts decode completely,
each with header `[1,1]` and a single root; the complete trees contain1919
nodes named `Effect`, including nested effects. `H_168` has two selected
objects: `ObjectList` names `tdt` and `tdt2`. Its parallel task bindings
are `[0,0,0,0,1,1]`, and `TaskParamList` contains, in order:
`ShowobjTask`, `RotateTask`, `ChangeColorTask`, `RumpShahdowTask`,
`ShowobjTask`, `ChangeColorTask`. Task IDs are not task-kind opcodes.

Targeted emulation of the `TaskId` reader (`0x006289f9..0x00628a2e`)
confirmed a zero default and signed truncation for float properties.
The original later uses that ID directly as an object-table index
(`0x006292a1..0x006292ae`). Yaobow matches conversion for valid IDs
and skips out-of-range bindings rather than redirecting a negative ID
to object zero or letting an invalid entry become a timing predecessor.
`OxnList` defines an additional, unselected `ClumpObject` labelled `mx`
before the two selected `StripObject` definitions. Do not draw every
definition or bind tasks by `OxnList` position. Native metadata reader
`0x006288f9` through `0x00628ab9` reads the object references, task
bindings, task parameters and object definitions separately.

Both selected objects use straight-strip geometry, authored vertex
color/alpha and texture resources. The first has rotation and a
trail capped at four samples with authored life0.5 and fps14; both have alpha-change
tasks. The texture names `HY\A.png` and `HY\highlite_32.png` resolve to
the archive's `tex\HY\A.dds` and `tex\HY\highlite_32.dds`. Registering
`JDumy`, drawing the unused clump, or displaying a static textured quad
would not implement this complete effect.

All three original M17 marks have flags `[0,0,0]`, `STORE=1`, scale0.2,
effect-times=-1 and effect-saver=0. The flags' best-guess save-tracking
meaning must not override explicit `STORE`. Native effect metadata
reader `0x0059b980` stores times at `+0x1f0`, effect-saver at `+0x1f4`
and distance clipping at `+0x1f8`; saver and stored-object state are
separate. Stored-effect snapshot/restore `0x0059bcc0` / `0x0059bdf0`
records the enabled value at `+0x184` and restores through the effect's
activation method, not by serializing its task clocks.

Activation `0x0059bc00` releases an old handle, creates the named effect,
attaches the object frame and starts playback. Disable calls
`0x00639b60`, which stops the task group through `0x00629b60(1)`,
queries the objects' remaining lifetimes, detaches while preserving
the world frame, and transfers the instance into a retirement map.
This is not equivalent to hiding a parent node or immediately dropping
all effect geometry. The actual renderer, task execution and retirement
lifecycle remain prerequisites; the decoder does not enable GOB effects
or relax the M17 item gates.

Validation: all40 PAL4-feature fileformat tests pass, including the
complete extracted effect corpus, ordered nested-effect/duplicate/string
round-trip, malformed-input handling and original `H_168` bindings.
Actual packed `H_168` inspection matches an independent original-byte
decoder for every node, typed property, task binding and unused object.
The release inspector also decodes all499 packed scripts. All226 shared
tests, scoped all-target checks, release builds, formatting and whitespace
checks pass. No original assets or user saves are modified.

### Bounded H_168 task playback: renderer integration still gated

`openpal4::effect_tasks` now compiles and executes the original six-task
subset independently of the renderer. It resolves selected object labels
against `OxnList`, validates the parallel task bindings, and rejects
ambiguous references, duplicate properties, unknown task fields and
unsupported task modes instead of projecting a partial program. The
original root also contains a `TargetList` with named points; none of
these six admitted tasks uses a target point. Geometry, render-state and
texture admission are deliberately not part of this task-only compiler.

Native task group `0x005ec0b0` separates startup from the first update:
the first tick shows the two selected objects and captures their current
colors without also advancing rotation, color or trails. Subsequent
ticks apply the first object's incremental rotation, alpha update and
trail sampling in authored order, followed by the second object's alpha
update. Rotation is delivered through the target's native-increment
operation; this module does not invent an Euler-to-world-frame mapping.
Trail snapshots copy the resulting world frame, not a local frame that
continues following the owner.

Color reader `0x0061c080` maps `Attr_Task_ChangeColor_Alpha` to `+0x88`
and `Attr_Task_ChangeColor_Rollback` to `+0x90`. Completion
`0x0061c330` stays false while rollback is set. Startup
`0x0061c350` captures the current RGBA; alpha-only mode preserves its RGB
rather than replacing it with the authored white end RGB. Update
`0x0061c510` alternates between the captured alpha and end alpha50,
using the authored one-second duration for each leg. Overshoot is
discarded at a leg boundary, not spent traversing another leg. The alpha
multiply/add retains a wider intermediate until the native float32
store; introducing a float32 product store can change a displayed byte.
Both original strips consequently pulse between alpha100 and50 while
keeping their authored RGB.

Despite zero authored time bias, each pulse advances the shared CRT
stream at task startup (`0x0061c453`) and at the return-to-outbound
boundary (`0x0061ca65`). The outbound-to-return boundary reuses the
duration without a draw. Both original builds advance the seed in
these zero-bias duration blocks without changing the one-second result.
The bounded field host uses the loader's shared CRT stream for these
draws; a detached source fade does not restart its color tasks.
The stock M17 GOB regression loads each of the three marks through
that host and ticks the field scene: from seed 1 the two task starts
consume 41 and 18467, leaving 6334 for the next script draw.

Trail reader `0x006213a0` converts FPS to its reciprocal. Update
`0x00621910` samples only when its accumulated time is **strictly greater**
than that interval, emits at most one sample, and resets the sampling
clock to zero. For the original fps14/life0.5/count4 graph, it recycles the
oldest of four slots, captures the already-updated source frame/color,
then ages every sample, including the newly captured sample, on that
same tick. The alpha expression at `0x00621f25` is truncated to a byte:

```text
sample_alpha * (1 - rank / maximum_count) * (1 - age / life)
```

Rank0 is newest; age is clamped to life. The denominator remains the
authored maximum count even before every slot has received a sample.
Initial clones have age=life and alpha0 (`0x006215c8` onward), so the
task-only representation omits those initially invisible samples.

Stopping is not natural task completion. Group stop `0x005ec190`
destroys tasks rather than calling their normal finish callbacks.
Trail destructor `0x00621320` invokes cleanup `0x00621800`, removing its
clones immediately; task stop must not invoke color finish to snap the
sources to the end color. The two source strips remain owned by the
effect's separate stop/retirement lifecycle. For these auto-alpha strips,
`0x00617d00` captures the current-alpha fade rate using the default0.8
duration returned by `0x00605df0`; `0x00618c80` applies the fade using
the current byte alpha. This source-strip fade, actual geometry/material
rendering and detached instance ownership are **not implemented** by the
task-only runtime.

Seven focused playback tests cover label/definition ordering, original
asset execution, independent color clocks, startup and interval
boundaries, color precision, bounded world-space trails, invalid-step
atomicity, stop cleanup and rejection of unsupported graphs. GOB effects
were still skipped at this task-only stage and dependent M17 item sources
remained gated; the renderer and complete callback integration follow below.

Validation: all233 PAL4 shared tests pass, including the seven new
synthetic/original-asset playback cases. The final focused rerun, scoped
PAL4 all-target check and release build also pass. No original assets or
user saves are modified; changes remain uncommitted.

### Rendering the bounded H_168 world effect

`world_effect.rs` now loads the actual `H_168` graph and textures through
the game VFS, registers its three original M17/5 GOB owners, and hosts
the task runtime above. This is not a general EFT renderer: unsupported
classes, graphs, strip modes, GOB lifecycle metadata and rendering
backends remain rejected, without a JDumy or unused `mx` placeholder.
M07 dust and M14 effect walls are still unsupported.

The selected `tdt` and `tdt2` definitions are centered, straight,
single-face, nonsequenced strips. Both are64x64; the authored property
is misspelled `Attr_Strip_Wdith`. Their XY scales are1.6 and approximately
4.599998, Z scales0.6/2.6, and local positions `[0,0,0]`/`[0,0,-2]`.
Both start with RGBA `[250,215,122,100]`. The PNG resource names resolve
to the original `tex/HY/A.dds` and `tex/HY/highlite_32.dds`; channels
are preserved as straight RGBA through decoding, caching and filtering.
Unused cylinder/sequence metadata is not another selected mesh.

Native straight geometry helper `0x006476b0` supplies the XY-plane
vertices `(-w/2,+h/2,0)`, `(-w/2,-h/2,0)`, `(+w/2,+h/2,0)`,
`(+w/2,-h/2,0)`, UVs `(0,0)/(0,1)/(1,0)/(1,1)`, and indices
`[0,1,2,1,3,2]`. `Attr_Strip_RS` controls transform order, **not**
blending: helper `0x00647bb0` with RS1 corresponds to engine-column
`T*S*Rz*Ry*Rx`. Admission currently requires zero X/Y strip rotations,
uniform XY scale and planar task rotation, where the source frame is
unambiguous. The complete GOB owner matrix supplies its separate
position, scale and XYZ orientation.

`Attr_Auto_AlphaBlend`, stored at strip `+0xa`, selects the native blend
branch. H_168's value1 uses `SRC_ALPHA/ONE`, including source alpha,
not the particle renderer's `ONE/ONE`. Straight draw `0x00647a50`
enables depth testing, disables depth writes, and maps authored cull0
to no culling through `0x00647680`. These are unlit, prelit-textured
strips, not lightmapped or dynamically lit scenery.

The outer effect render pass `0x0062f4c0` explicitly saves D3D state28
(`FOGENABLE`), sets it to0 at `0x0062f532`, draws effects and restores it
at `0x0062f56b`. Inheriting scene fog would therefore be wrong even
though the straight helper itself does not change fog. `Render_Last`
is read through attribute pointer `0x008bf590`, then stored at source
`+8` by `0x006184f6`. Registration `0x0062f686` routes these sources
to the final list, drawn at `0x006318d4`. Attribute pointer
`0x008bf7f4` is **FlipUV**, not Render_Last.

A dedicated world-space `Pal4Effect` shader and Vulkan capability gate
implement these states, including fog-free rendering after ordinary
scene transparency. Color is per-instance packed ARGB vertex data;
updates use frame-owned dynamic vertex snapshots, not shared material
tint mutation. Unsupported backends do not advertise this capability.

Each instance owns two source draws and its bounded trail draws as
independent scene roots. Active sources explicitly compose the owner's
current matrix; trail samples keep their copied world frames. Repeated
enable force-replaces the active task group with fresh clocks, colors
and rotation. Disable destroys trails immediately, freezes source world
frames, and applies the native0.8-second retirement fade even when the
GOB owner becomes hidden, disabled or moves.

The retirement fade subtracts `rate * double_dt` from the **current
byte alpha** and truncates on every tick; it is not an interpolation
from original alpha. For example, alpha100 with0.1-second ticks becomes
87 then74, not75. Hidden retired draws are pooled until scene unload,
so repeated activation reuses resources without dropping buffers or
descriptors referenced by queued frames; live retiring instances are
never stolen by a new activation.
Unloading an owner hides all its independent source/trail roots, including
retiring draws; keeping those resources scene-owned must not leave visible
orphan effects behind.

`giSetObjectVisible`, native GOB activation and stored-state restoration
use this lifecycle. `effect_activations` persists only each admitted
STORE owner's enabled boolean, scoped like other object progress.
Load restarts enabled effects rather than serializing task clocks,
colors, trails or detached afterimages. Real-time visual updates do not
depend on the disabled owner's component updates.

Five focused tests cover original packed EFT/DDS/GOB admission,
unsupported-shape rejection, native geometry/UVs and independent vertex
colors, activation/restart integration, copied trail frames, detached
quantized retirement, host-unload cleanup and overlapping-instance resource
reuse. All238 PAL4 shared tests and13 renderer tests pass; scoped
all-target checks and the release build
also pass. Authenticated owned-release screenshots show the original
rotating glyph and its glow: the enabled shot differs from the stored-
disabled baseline by113045 pixels over the comparison threshold.
Subsequent screenshots verify animation, and repeated scene loads
verify all three enabled/disabled save records. A rear-side shot is
correctly occluded by the opaque pillar.

Real decorative effects alone were not proof that original `func7001`
completed correctly. At this stage the sources still refused surplus
inventory; the subsequent model-opacity implementation and full callback
acceptance below validate the bounded callback, but not physical exit traversal.
No original
assets or pre-existing saves are modified; owned process, discovery
credentials and exclusive test slots are cleaned up.

### Native object material fades: bounded static-DFF playback

`giOBJBlendOut` and `giOBJBlendIn` now enqueue timed, optionally waited
tasks for supported static-DFF clumps instead of snapping their visibility.
Original local handlers are `0x005e65a0` / `0x005e67c0`; the task vtables
at `0x0084a610` / `0x0084a61c` identify out update `0x005e6690` and the
shared in update `0x005e38b0`. Task base startup `0x007dbd00` suspends
the current script when the third argument is true. Untagged blends
coexist and write in insertion order rather than replacing an earlier
fade on the same object.

Native clump helper `0x006618c0` visits every atomic; `0x00661880`
overwrites each material's RGBA. These are white RGB writes, not an
alpha multiplier on the authored material tint. Out starts at255;
in enables the object and starts at0. Updates use linear interpolation
`0x00661bf0` and truncating conversion `0x0067441c`: quarter-second
samples of a one-second fade are out191/127/63 and in63/127/191.
Elapsed is stored as f32, but the native comparison and division use
the unrounded accumulated value. At normal completion, out restores
full white RGBA before disabling/removing the GOB; in restores full
white without another enable.

Nonpositive out duration completes on the first update **without hiding**
the object. Out also stops without a further color write if the GOB has
been disabled externally; in continues writing to a disabled clump.
In with a nonpositive duration restores white on its first update.
Per-task completion handles keep waited calls distinct from concurrent
blends and release on scene/task teardown. The object queue clears on
block replacement; it does not retain a scene or create independent
render roots. Updates pause with the gameplay menu and use the same
fast-forwarded time as other GOB motion tasks.

Rendering uses instance-local RGBA variants for `TexturedNoLight` and
`TexturedLightmap`, with original alpha255 materials and verified
opaque/cutout/alpha-blend modes. It does not broaden PAL3 actor-alpha
capabilities. Unsupported shaders, skeletal/morph components, authored
material-alpha routing and additive/multiply modes retain the previous
visibility fallback with a warning. A whole clump is preflighted;
renderer rejection rolls back earlier writes. The eleven original
M17/5 callback models (`move1..8`, `JA01`, `JA02`, `mark`) all qualify.

Fractional alpha uses depth-tested, non-depth-writing premultiplied
blending; full alpha returns to the original blend/depth key while
retaining native white RGB. Camera-distance clipping composes with the
model alpha. Cutout masks remain active in translucent lightmap variants,
and live source UV parameters are copied without mutating cached
materials. Deferred/recreated static meshes retain their color.

Saving is refused while object fades run, including forced agent saves,
and `/v1/state.script_running` includes non-waited blends. For touched
STORE objects, `model_activations` records the enabled boolean only.
Restoration precedes controller/reward snapshot restoration so ordinary
enable cannot rewind their saved cursors. No blend clock or transient
material color is serialized.

Validation covers seven focused clock/model tests, including all eleven
original callback models plus the lift clump, overlapping tasks, teardown
wakeup, recreation and transactional rejection. All245 PAL4 shared tests and18 renderer tests
pass; the latter includes actual Vulkan readbacks for both model shaders,
graded alpha, cutout rejection, camera clipping, white-RGB replacement,
unmodified siblings, queued frames and original-pipeline restoration,
plus the existing PAL3 actor/quad regressions. Scoped all-target checks,
release build, rustfmt and whitespace checks pass. An authenticated owned
release verifies stored model activation across repeated capture/reload,
preserves a running lift's exact cursor and hidden-active snapshot, and
retains the effect/item-source gates; existing save hashes are unchanged.

Model opacity alone did not remove the whole-program item gate. The
following integration validates its bounded M17 callback dependencies; M07 dust
and M14 effect-wall families remain separate prerequisites.

### M17 callback dependency integration, reload and physical exit acceptance

The original M17/5 `blue`, `red` and `yellow` programs now preflight
all nine real sphere models, three admitted `H_168` hosts,
eleven native-color-capable clumps and the complete `MO002` motion.
Effect ownership is not inferred from owner geometry: these effects have
independent render roots. Camera preflight requires all five named
`viewDispr` records and both `viewBow` records in their original files,
with finite supported instant/orbit data. Missing records and unsupported
renderers/clumps keep the entire source fail-closed. These complete
programs are now admitted; the temporary `EXIT_TRAVERSAL_VERIFIED`
constant has been removed after final-source physical exit acceptance.

Admitted hidden sphere targets start logically inactive, matching their
unregistered models. The raw GOB entry's `active=1` must not make all nine
hidden targets appear solved to `giGetVisibleObject`. This adjustment is
restricted to admitted sphere targets and precedes stored-state restoration;
it does not change hidden dummy flags or discard saved hidden-active states.

Original `func7001` is executed unchanged. It considers logical activation,
not rendering visibility, and requires all nine spheres for the final
sequence. The three stored effects are enabled/retained, **not shut down**.
The ordered fades are `move4`, `move3`, `move1`, `move2`, `move8`, `JA02`,
`JA01`, `move7`, `move5`, `move6` (0.5 seconds each), then the waited
one-second `mark` fade. The original black flashes, seven camera runs,
`giGOMTouch("MO002")`, 12-second wait, mode5 auto-seek and player unlock
all run through their real runtime implementations.

All eleven faded props are non-STORE objects. Native `M17_5_init` first
reveals them, then hides `move1..8`/`JA01`/`JA02` when all nine spheres
are active, and hides `mark` when all three effects are active. Save-load
reconstructs those exact activation-derived hidden states after restoring
the sphere/effect records. It does not serialize nonstored props across
visits or replay the rest of init, which also resets `MO002`'s position
and schedules scripts. Existing lift/controller cursors remain intact.

The 247 PAL4 shared tests pass, including original-script probes in two
color orders, initially enabled/disabled marks, exact fade arguments and
camera order, native-init reconstruction, missing camera records and
inactive initial spheres. Scoped all-target checks, release build and
formatting pass. An isolated final-source release uses insufficient
and surplus inventories, normal-time stepping and actual physical F from
valid lower floor beside the yellow source for the final color. It verifies
ordered sphere activation, exact three-item
consumption, once-per-visit refusal, both ordinary and forced-save409s
while busy, all eleven actual fade completions, the full gate motion and
owned `wc001` start/stop, camera auto-seek and player control restoration.
Repeated completed reloads and hidden-active sphere records preserve the
solved props without resetting the gate or spending items. Existing save
hashes are unchanged; owned process, discovery and slots96/97 are removed.

**Physical exit acceptance passes without a traversal-code change.** The
earlier straight walk from the central floor approached the dais's walled
south face near Z-429.48. The negative sampled search stopped at Z-950,
excluding the authored north-side stair entrance near Z-1021.61.
The original floor extends north to Z-1224; its staircase lies between
approximately X-51.82 and X56.59, rising from Y0.4 to the Y110.2 dais.
Neither a larger step allowance nor a dynamic `MO002` rider collider is
needed. Its root Y448.4 is not a walkable deck.

Immediately after the final callback returns control, the accepted route
walks north along the west lower floor to Z below -1060, east to the
stair center, then south up the stairs and across the exit plane.
The final-source run starts at the actual physical-F stance, with no
post-callback teleport or reload before walking. Waypoints are approximately
(-778.33,0.4,-1095.16), (11.88,0.4,-1106.25) and
(11.72,110.22,-761.16). VM trace records the original `func2002` dispatched
by EVF `ev_M17_5_11`, centered near (2.69,152.43,-820.05).
This proves the controller's usable exit and trigger, not completion of
that separate, plot-dependent story/battle script. No collision, actor
step-height or jump behavior was changed. Temporary mesh-export diagnostics
were removed. M07 dust and M14 effect-wall programs remain unsupported.

### M07 dust: bounded H_077 task playback, rendering still gated

Original M07/4 `MO004` and `MO005` each have the complete stored machine
program `[16,0,20,15,15]`, not an isolated target toggle. Task16 restores
the authored pose; task0 lowers the source over1.5 seconds with movement-owned
looping `wc001`; task20 starts a1.5-second quake with amplitude20/frequency55;
the last two tasks enable `dust01/02` or `dust03/04`. All use predecessor-relative
wait mode1 with zero delay. The quake task's expectation is0, independently
of its1.5-second camera lifetime; dust must not wait for that lifetime to end.
The source models retain their authored scale1.02
and camera-collision metadata. These programs remain unsupported as a whole.

All four dust targets are nonstored EFFECT8 objects using `H_077`, with
effect-times1 and effect-saver0. This needs finite playback and particle
retirement, not the stored, indefinitely running `H_168` lifecycle.
`H_077` selects `P_01`, `lz` and `yzt3`: two
`RtkPrtStdAtomicObject` definitions and one `CylinderObject`.
Their definition indices are0,1,3; the unselected index2 `mx` clump must
not be drawn. The particle texture is `HY\smoke 1.png`, and the cylinder
uses `HY\914_1.png`; actual resource/geometry admission remains separate.

`effect_dust_tasks.rs` now compiles and executes all ten original tasks
against an object-operation interface. Task bindings are
`[0,0,0,1,1,1,2,2,2,2]`: show/decrease/hide for each particle object,
then show/scale/alpha-change/hide for the cylinder. Selected labels,
definition classes, task fields, supported wait modes and finite parameters
are validated before playback. Duplicate/ambiguous references, changed
bindings, inherited tasks, absolute scaling, unsupported color modes and
unknown task fields are rejected rather than partially projected.
This compiler does not validate particle/cylinder render definitions or
register a GOB effect.

Native base task predicates `0x005ebea0` / `0x005ebef0` and group update
`0x005ec0b0` distinguish waiting, startup, running and completion. Mode2
starts at its absolute waiting-time boundary; mode1 with a predecessor
requires strictly greater elapsed time after that predecessor completes.
Startup does not also consume that tick as running time, and group cleanup
occurs on the update after all tasks finish. The first particle's show is
delayed0.5 seconds, but its decrease task starts independently at time0;
waiting for show before starting decrease would change the original graph.

Native `DecressTask` startup `0x0061d070` invokes the particle object's
decrease interface once with its authored one-second interval. The object's
own updater, not repeated task callbacks, must implement the gradual change.
Its task expectation is independently2 seconds for `P_01` and1.5 for `lz`.
Native scale startup/update `0x00622660` / `0x00622750` treats result0 as
incremental scale velocity: `(20,5,20)` per second, **not an absolute end
scale**. This mode does not clamp its last update to the0.5-second expectation,
so a coarse tick can overshoot. The delayed0.2-second alpha-only task captures
current color at startup, preserves RGB and fades alpha to0. Stop cancels
task dispatch without snapping unfinished color/scale or hiding the objects;
remaining particle lifetimes and scene retirement belong to the future host.

Six focused synthetic/original-asset tests cover independent startup,
strict predecessor boundaries, last-tick relative-scale overshoot,
delayed alpha capture, cancellation, invalid-step atomicity, rejected graph
variants and the complete packed `H_077` program. All18 related task/effect
lifecycle tests, scoped shared/binary all-target checks, release build and
formatting pass. An authenticated owned release verifies both M07 sources
still refuse named interaction (400, no admitted examine handler); physical
F leaves inventory, original poses, quake and motion state unchanged, and
neither starts its `wc001` sound. Owned process, discovery and slots96/97 are
removed; pre-existing save hashes are unchanged. This task-only prerequisite
does not enable M07 or M14 activation programs.

### M07 dust: bounded native cylinder geometry and material

`effect_cylinder.rs` parses the selected `yzt3` cylinder independently of
GOB admission. All26 original properties are checked; unknown/duplicate
fields, nonfinite values, invalid texture paths and unsupported rendering
modes are rejected. The admitted geometry subset is non-star, uncentered,
unflipped, unrotated and full360 degrees, with3..128 sides. This is not a
generic approximation of other cylinder variants.

Original reader `0x0060bde0`, builder `0x00642da0` and sine/cosine helper
`0x0079049d` establish the H_077 mesh: eight separate side quads,
32 vertices and16 triangles, without caps. Each quad orders vertices
upper/lower at angle i, then upper/lower at angle i+1, with triangle
indices `[0,1,2,1,3,2]`. Upper/lower radii are10/2 and Y is20/0.
The angular step and trig results are stored as floats; the final pair
is not welded or snapped onto angle0. The authored local position
`(20,8,19)` and initial scale `(0.2,0.2,0.2)` remain separate from mesh
coordinates. Shrink-size is validated but unused in this non-star branch.

The original `HY\914_1.png` resolves to the packed64x64 DDS.
Native UVs add half a texel on both axes: upper
`(i/sides + 0.5/width, 0.5/height)`, lower
`(i/sides + 0.5/width, 1 + 0.5/height)`. They retain linear repeat
sampling, including coordinates beyond1. Texture dimensions are therefore
required before constructing the final mesh.

Native color setter `0x00642d70` caps alpha at254, including authored255.
The actual initial color is `(251,238,0,254)`, not255 alpha. Geometry
color writes preserve straight RGB and enforce the same cap; the delayed
task consequently captures254. A combined original-graph/cylinder test
checks the delayed fade's intermediate alpha190 and final0, with RGB
unchanged and the independent relative scale task still advancing.
The bounded field host applies the cap on later task writes as well as
on construction; stock H_077 fades down, so the field regression injects
alpha 255 at the task adapter and checks the retained color and draw mesh.

Native draw `0x00643a30` uses SRC_ALPHA / INV_SRC_ALPHA for this cylinder,
depth testing without depth writes and no culling. It does not force the
strip-specific fog exemption or Render_Last behavior. The PAL4 prelit
effect shader now supports inherited scene fog while retaining straight
texture/vertex RGBA through filtering. Transparent ordering uses an explicit
material `render_last` flag rather than treating every PAL4 effect shader
as a late strip. Existing H_168 materials explicitly retain Render_Last,
additive blending and their fog exemption. Material-cache identity includes
both ordering and fog-exemption states, preventing accidental sharing.

Validation: all21 related shared effect tests pass, including the actual
packed cylinder/texture and task integration. Vulkan readbacks cover
straight-alpha filtering, normal/additive blending, depth rejection,
disabled depth writes and inherited/exempt fog; PAL3 quad/actor and PAL4
model-color GPU regressions also pass. Scoped all-target checks, release
build and formatting pass. The rebuilt release completes the full M17
callback, physical exit route and reload acceptance, while both M07
sources still reject incomplete activation without side effects.
Owned processes/discovery/slots are cleaned up and existing save hashes
are unchanged. Finite nonstored effect playback/retirement and complete M07
controller acceptance remain pending; this geometry/material prerequisite does
not register H_077 or admit M07.

#### Bounded H_077 standard particles (`effect_particles.rs`)

`effect_particles.rs` implements the verified `RtkPrtStdAtomicObject`
(`0x84b7d0`) and `0x1b8`-byte inner particle system for `H_077`'s `P_01` and
`lz` emitters without admitting any GOB effect yet:

- **91-property strict parser (`0x611c70..0x613349`):** requires
  `Attr_Prt_EmitterType == "长方体"` (GBK `b3 a4 b7 bd cc e5`, cuboid mode 0),
  `Attr_Prt_Is_Billboard == 0` (mode 0 `RpPTank`), `Attr_Prt_AlphaBlend_off == 1`,
  `Attr_Prt_ColorGradual == 1`, `Attr_Prt_SizeGradual == 1`, zero unverified
  mode/force/pre-render/bias fields, and a safe relative texture path mapped
  to `\gamedata\effect\tex\<path>.dds` (both `P_01` and `lz` decode the 32x32
  `HY\smoke 1.dds` texture).
- **Verified native quirks:**
  - `0x644330` ignores `Attr_Prt_Use_AlphaBlend`/`Src`/`Dest` and maps
    `Attr_Prt_AlphaBlend_off > 0` to standard `SRC_ALPHA / INV_SRC_ALPHA`
    (`BlendMode::AlphaBlend`, `DepthMode::TestOnly`, `CullMode::None`,
    `fog_exempt: false`, `render_last: false`).
  - `0x646a63..0x646b3d` maps cuboid `Size_x -> X`, `Size_y -> Z`, `Size_z -> Y`.
  - `0x647220..0x64736a` applies `Gravitate` directly to particle position
    along `normalize(grav_world - pos) * (gravitate * dt)` (pushing `lz`
    radially outward at 5 units/s).
  - `0x64716f..0x647210` computes `2DRotateGradual` rate as `end - start`
    without dividing by `life`, unlike `ColorGradual` and `SizeGradual`.
  - `0x613d30` / `0x645ed6..0x645ef8` implements `DecressTask` by capping
    emission bursts at the old `cur_limit`, then storing
    `max(trunc(cur_limit - trunc(max_prt / time) * dt), 0)` for later
    emission ticks. The whole subtraction is truncated, not only its
    decrement; see the subsequent emission-control appendix.
  - `0x6135e0` / `0x613600` (`Visible`) toggles both update and render;
    `0x6466c0` builds local `T * Rz * Ry * Rx * S`; `0x7ad8ba`/`0x7ae780`
    builds rotated camera-aligned billboard quads.

Validation: all 27 shared effect tests pass (including synthetic rejection,
cuboid axis swap, radial gravitate, `2DRotateGradual` vs `ColorGradual`/
`SizeGradual`, `DecressTask` cap reduction, billboard quad math, and packed
original `H_077` `P_01`/`lz` parsing, 32x32 texture decode, and full 10-task
`DustTaskRuntime` completion); `cargo check -p shared --no-default-features --features pal4,agent --all-targets`
and `rustfmt` pass.

### Native Magic catalog, learning state, and script grants

Disassembly of `pal4_dump.exe` establishes the exact native Magic (仙术) data
model and script hooks:

- **Catalog (`Pal4db.db` `Magic` table):** 143 total rows across 5 elements
  (`FELEMENTS` 0..4 = Water/Fire/Thunder/Wind/Earth); IDs `5000..5029` (6 per
  element, `NEED_POINT > 0`) are playable spells, while `5030+` (`NEED_POINT == 0`)
  are enemy spells. `GameplayCatalog::from_database` now loads `Magic` into
  `GameplayCatalog::magics` with `player_magics_for_element`.
- **Total 仙灵 points (`0x00584580`, vtable `0x843f58` slot 0):**
  `level + 9` for Mengli (`role == 2`), `level + 4` for Tianhe/Lingsha/Ziying.
- **Per-character MagicManager (`player + 0x938`):**
  stores `learned_magics: [Vec<i32>; 5]` and `magic_investments: [Vec<(i32, i32)>; 5]`.
  `getElementUsedPoints` (`0x0042fa20`) sums invested points per element;
  `getRemainingPoints` (`0x0042fa70`) returns `total_points - sum(used[0..5])`.
- **Learning eligibility and transaction (`0x00457470..0x004574dc`, `0x00459018..0x004590af`):**
  requires an `in_team` playable role, unlearned player spell (`need_point > 0`),
  `used_in_element >= NEED_TOTAL_USED_POINT`, and `remaining_points >= NEED_POINT`.
  Learning records `(magic_id, NEED_POINT)` in `magic_investments[element]`
  (`0x0042f300`), appends `magic_id` to `learned_magics[element]` (`0x0042ee40`),
  and adds `+NEED_POINT` to the character's element affinity (`EFE_WATER`..`EFE_EARTH`,
  `0x0045905c..0x0045908b`), preserved across level-ups in `recalculate_player`.
- **Script hooks:**
  `giGrantMagicSystem(bool magic1, bool magic2)` (`0x005d6170`) persists grant
  flags `0x14` (`magic1`, gating the 5 element buttons at `0x00458ca4`) and
  `0x13` (`magic2`, gating the single button at `+0xa8` at `0x00458c7e`).
  `giCheckMagicMastered()` (`0x005d61b0` -> `0x0042faf0`) returns true iff any
  `in_team` party member has at least one spell in `learned_magics[0..5]`.
  `Pal4PersistentState::any_party_magic_mastered` implements this predicate;
  `scripting.rs::check_magic_mastered` intentionally retains its temporary `1`
  return until tab 3 (`magicWindow.xml`) UI is wired in `pal4-ui-magic-ui`.

Validation: 20/20 `shared` `persistent_state` unit tests (including
`magic_learning_rules_points_affinity_mastery_and_persistence`), 3/3 real-asset
`pal4_gameplay_data` tests against owned `Pal4db.db`, `cargo check -p yaobow --all-targets`,
`cargo fmt --all -- --check`, and `git diff --check` passed.

#### Native Magic tab 3 UI (`magicWindow.xml`) and `giCheckMagicMastered` switchover

`IPal4MenuState` (`crosscom/idl/openpal4.idl` / `menu_state.rs`) now exposes
the Magic query and learning bridge, `session.rs` and `menu_state.rs` enable
tab `3`, and `scripting.rs::check_magic_mastered` (`giCheckMagicMastered`)
now returns `i32::from(state.any_party_magic_mastered())` instead of a
hard-coded `1`.

`yaobow/yaobow/scripts/openpal4/magic_menu.p7` renders `magicWindow.xml` for
tab `3` (`factory.p7` / `game_menu.p7`):
- 5 element buttons (`BtnMagicWater..Earth`, gated by `magic_elements_granted`)
  and `BtnStunt` (gated by `magic_learn_granted`, `PanelStunt` deferred).
- `ImageWuling` active-element highlight (`PicWater`/`PicFire`/`PicThurder`/`PicWind`/`PicEarth`).
- Role header (`BtnLeft`/`BtnRight`, `zi0` `StaticRoleName` image).
- Point counters (`zi1` used in element, `zia` total 仙灵, `zib` remaining 仙灵),
  6 spell rows (`StaticMagicName0..5` + `BtnMagicPoint0..5` showing `已学会` or
  `NEED_POINT`), and `EditInfo`/`EditProp` descriptions via `text_at_native_sc`.
- Pointer click and keyboard (`Up`/`Down`, `Q`/`E`, `Enter`/`Space`, `Num1..Num4`)
  navigation and atomic learning.

Validation: 20/20 `persistent_state` tests, new 3-scale
`magic_tab_renders_elements_points_and_learns_with_mastery_and_grants` +
`app_factory_and_actor_controller_compile_with_menu_contracts`, `cargo check`,
`cargo build`, `cargo fmt --all -- --check`, and `git diff --check` passed.
Isolated original-asset acceptance (owned PID 25519, 2560x1782) visually
verified `magicWindow.xml`, real `冰咒` learning (`0/5/5` -> `5/5/0`, `已学会`),
Water->Fire `ImageWuling` switching, Mengli's 10-point role switch, clean
engine log, and unchanged user-save/config/owned fingerprints; owned resources
and helper were removed.

#### Native `PanelStunt` (特技) view in Magic tab 3

`GameplayCatalog::from_database` now loads `Pal4db.db`'s `Stunt` table into
`GameplayCatalog::stunts` (25 playable character stunts `5500..5524` with
per-role `ePT_*_LV_LMT` unlock levels). `Pal4PersistentState::role_stunts`
computes each character's known stunts as the union of level-unlocked stunts
(`level_limits[role] > 0 && level >= level_limits[role]`) and script-granted
stunts in `PlayerState::skills` (`giPlayerAddSkill`), exposed via 5 Stunt
query methods on `IPal4MenuState`.

`magic_menu.p7` now supports `BtnStunt` (`element = -1`, gated by
`magic_learn_granted` / `0x13`), switching between `PanelMagic` and
`PanelStunt`, hiding unused `Stuntpic0..6`/`BtnStunt0..6`/`Magicpic0..5` rows,
and displaying selected stunt descriptions/effects in `EditInfo`/`EditProp`.

Validation: 3/3 real-asset `pal4_gameplay_data` tests, expanded 3-scale
`magic_tab_renders_elements_points_and_learns_with_mastery_and_grants` +
factory compile test, `cargo check`, `cargo build`, `cargo fmt --all -- --check`,
and `git diff --check` passed. Isolated live acceptance (owned PID 27598,
2560x1782) verified `PanelStunt` switching (`猎兽`, `飞羽箭`, story-granted
`落星式`), stunt selection updating `EditInfo`/`EditProp`, clean `StaticRoleName`
header without text overlap, unchanged canonical state/script globals, clean
engine log, and intact user files; owned resources cleaned. (Full M01 `func2004`
live tutorial save/reload walkthrough remains open under `pal4-ui-magic`.)

### Native Mission/Story journal tab 5 (`MissionWindow.xml`)

Disassembly of `pal4_dump.exe` establishes the native `MissionWindow`
filtering rules:
- **Active Missions (`getActiveMissions`, `0x004dac10`, `0x004dade9..0x004dae18`):**
  `Mission` rows carry `DEPENDED_ID` (row key), `QUEST_ID` (threshold), and
  `TRUNK` (index into `script_globals`). For each `TRUNK` ascending, the
  active mission is the row with the highest `QUEST_ID <= script_globals[TRUNK]`
  (unstarted quest lines with `script_globals[TRUNK] == 0` are excluded).
- **Unlocked Stories (`Story_isUnlocked`, `0x0046f850`):**
  `Story` rows are unlocked iff `story.ID < script_globals[0]` (main plot ID).

`GameplayCatalog::from_database` now loads `Mission` (195 rows) and `Story`
(33 rows) from `Pal4db.db` with `active_missions` and `unlocked_stories`.
`IPal4MenuState` (`openpal4.idl` / `menu_state.rs`) exposes 6 Mission/Story
query methods and enables tab `5` (`session.rs` / `menu_state.rs`).
`yaobow/yaobow/scripts/openpal4/mission_menu.p7` renders `MissionWindow.xml`
in both `BtnMission` (active quests + `EditDescription`) and `BtnScenario`
(unlocked story chapters + `ListStory` memo) modes with keyboard (`Up`/`Down`,
`Num1..Num6`) and pointer/wheel scrolling.

Validation: 3/3 real-asset `pal4_gameplay_data` tests, 3-scale
`mission_tab_filters_active_missions_and_unlocked_stories_from_globals` +
factory compile test, `cargo check`, `cargo build`, `cargo fmt --all -- --check`,
and `git diff --check` passed. Isolated live acceptance (owned PID 30303,
2560x1782) verified `MissionWindow.xml` rendering, mission selection updating
`EditDescription`, `BtnScenario` switching to `PanelScenario`, unchanged
canonical state/script globals, clean engine log, and intact user files;
owned resources cleaned. (`ImgMission` quest preview artwork, `giShowQuestDialog`,
and `giShowTutorial` presenter remain open under `pal4-ui-quests`.)

### Native Forging catalog, grants, atomic Founding and tab 4 (`SmithWindow.xml`)

Disassembly of `pal4_dump.exe` establishes the native Forging script hooks:
- `giGrantSmithSystem(bool s1, bool s2, bool s3, bool s4)` (`0x005d6100`)
  persists system grant flags `0x0f..=0x12` (`Pal4PersistentState::smith_system_grants`).
- `giAddPrescription(int id, bool notify)` (`0x005d7780`) adds an unlocked
  `Prescription` ID (`Pal4PersistentState::prescriptions`); `notify == false`
  still records the prescription.

`GameplayCatalog::from_database` now loads `Pal4db.db`'s `Prescription` table
(150 rows: 54 `TYPE == 0` Founding/熔炼, 44 `TYPE == 1` Smithery/锻造, 52
`TYPE == 2` AddMagic/注灵). `Pal4PersistentState::can_forge_founding` and
`forge_founding` implement atomic Founding transactions (validating mode grant,
unlocked prescription, `TYPE == 0`, valid `PRA_PRODUCT_ID`, sufficient money,
and aggregated material counts, consuming materials and money and granting
`PRA_PRODUCT_ID` without mutating state on rejection).

`session.rs` and `menu_state.rs` now enable tab `4` (completing all 7 main
toolbar tabs `0..=6`), `IPal4MenuState` exposes 10 Forging COM methods, and
`yaobow/yaobow/scripts/openpal4/forging_menu.p7` renders `SmithWindow.xml`
(`ButtonFound`/`ButtonSmithery`/`ButtonAddMagic`, `ListPrescription`,
`EditPrescriptionInfo`/`EditPrescriptionAttr`, product `EditEquipmentInfo`/
`EditEquipmentAttr`, and `anniu1` Founding action).

Validation: 3/3 real-asset `pal4_gameplay_data` tests, 3-scale
`forging_tab_enforces_grants_and_atomically_crafts_founding_recipes` +
factory compile test, `cargo check`, `cargo build`, `cargo fmt --all -- --check`,
and `git diff --check` passed. Isolated live acceptance (owned PID 32150,
2560x1782) verified `SmithWindow.xml` rendering, real atomic Founding of
`8101 锋灵刃` (`money` `1000 -> 550`, `3131`×3 & `3169`×2 consumed, `3505`
granted), Smithery mode switch, clean engine log, and intact user files;
owned resources cleaned.

#### Per-instance Smithery (`TYPE == 1`) and AddMagic (`TYPE == 2`) upgrades

`EquipmentDefinition` now loads `EA_FORGE_POTENTIAL` (`gameplay.rs`), and
`PrescriptionDefinition` loads the 7-slot `EET_*` compatibility mask plus
19 integer `bonus_stats` columns (`PRI_*`, `EFE_*`, `PAA_*_ADD`).
`Pal4PersistentState` persists `forged_instances: HashMap<u64, ForgedEquipmentInstance>`
keyed by unique equipment instance ID, applied in `recalculate_player` so
forged bonuses survive level-ups and never alias plain grouped backpack copies.
The upgrade path checks mode grants, unlocked prescriptions, `EET_*` type
compatibility, and aggregated material stock. AddMagic retains its single-灵
limit and does not draw from the CRT stream.

For Smithery, `0x49c22d` checks that the equipment's current potential is
positive. The normal Forging toolbar sets the free-menu flag (`0x482cfb`).
That path offers confirmation for both ordinary attempts (`0x49c5d5`) and
overdrafts (`0x49c4d1`), with a distinct warning for the latter. The fixed
80-money charge at settlement belongs to the separate flag-zero path.
Founding and AddMagic fees are outside this Smithery change.

After processing materials, `0x590565` subtracts the recipe's potential cost.
`0x5905bd` then seeds the shared CRT with `time(NULL)` and draws once, even
when success is guaranteed. Success requires `rand() % 100 < chance`:
100 for nonnegative remaining potential, 10/9/8/7 for −1/−2/−3/−4, and 6
for −5 or less. Potential is written before the comparison. A failure spends
materials and signed potential but applies no bonus; an unresolved material
returns before the RNG path. Native instruction probes exercise both sides
of each cutoff and verify the resulting CRT state.

`IPal4MenuState` exposes 4 per-instance Forging methods, and `forging_menu.p7`
renders the active role's equipped items in `ListEquipment` (`ButtonLeft`/
`ButtonRight`/`Q`/`E` role switching), displays remaining potential and forged
count in `EditEquipmentAttr`, and wires `anniu1` ("锻造" / "注灵") to
`apply_smith`.

Initial upgrade implementation validation (before the native Smithery
fee and RNG corrections above): 132/132 `shared` `openpal4::` tests, 3/3 real-asset
`pal4_gameplay_data` tests, expanded 3-scale
`forging_tab_enforces_grants_and_atomically_crafts_founding_recipes` (covering
Founding, per-instance Smithery, distinct-instance isolation on swap, and
save/reload), `cargo check`, `cargo build`, `cargo fmt --all -- --check`,
`git diff --check`, and isolated live acceptance (owned PID 39034, `8000 习武`
on equipped `3505 锋灵刃`, `money` `500 -> 480`, `3131`×2 consumed, clean log,
user files intact) passed.

### Native `TutorialWindow` presenter and `giShowQuestDialog` flow

- **`Pal4db.db` `Tutorial` table (26 rows):** loaded into
  `GameplayCatalog::tutorials` (`gameplay.rs`), verified against owned original
  `Pal4db.db` in `pal4_gameplay_data.rs`.
- **`DialogKind::Tutorial` (`native_dialog.rs`):** `DialogArtwork::load` now
  parses `TutorialWindow.xml` and loads `kuang0`/`biaoti0`/`maimai0` imagesets;
  `NativeDialogPresenter` renders `di`/`kuangshang`/`kuangzhong`/`kuangxia`,
  paginated `EditInfo` text, and `BtnOk` confirmation (inheriting modal script
  `Yield`, input blocking, and `fast_forward` auto-skip from `begin_dialog`).
- **Script hooks (`scripting.rs`):**
  - `giShowTutorial(int iKey)` (`0x005e71f0`) looks up `catalog.tutorials[&iKey]`
    and invokes `begin_dialog(..., DialogKind::Tutorial, [0.0, 0.0])`.
  - `giShowQuestDialog(string& in)` (`0x005d7350`) presents a modal
    `DialogKind::Confirmation` dialog instead of silently returning, and
    `giGetQuestDialogResult()` returns `1` on confirm (`choice == 1`) and `0`
    on cancel rather than hard-coding `1`.

Validation: 132/132 `shared` `openpal4::` unit tests (updating
`session::tests::menu_requests_respect_grants_and_block_closing_input_without_changing_script_lock`
for enabled tabs `3..=5`), 3/3 real-asset `pal4_gameplay_data` tests verifying
all 6 newly loaded tables (`Magic` 143, `Stunt` 218, `Mission` 195, `Story` 33,
`Prescription` 150, `Tutorial` 26), `cargo check`, `cargo build`,
`cargo fmt --all -- --check`, `git diff --check`, and isolated live boot check
(owned PID 34396, clean engine log, user files intact) passed.

### Native on-screen World Map picker (`WorldMap.xml` + `worldMap.csb`)

Disassembly of `pal4_dump.exe` establishes the native `WorldMapWindow` flow:
- **Button-to-scene table (`0x00483700..0x00483ceb`):** maps `WorldMap.xml`
  `Btn1..Btn21` to the 21 exact scene/callback IDs (`M05`, `Q05`, `M15`, `M03`,
  `Q13`, `M17`, `M13`, `Q09`, `Q08`, `Q01`, `Q06`, `M14`, `Q03`, `Q02`, `M09`,
  `Q07`, `M11`, `M02`, `Q04`, `M19`, `Q10`).
- **State gating (`giWorldMapSetState`, `0x005d49d0` -> `0x00484040`):**
  stores per-destination `state` and shows the button iff `state != 0`.
- **Native script execution (`0x00483fe3`, `0x00484721..0x0048477a`):**
  on `giShowWorldMap()`, runs `worldMap.csb::init()` against live
  `script_globals` to populate unlocked buttons, and on clicking an unlocked
  `Btn{i}` runs `worldMap.csb::<scene>()` to resolve `(scene, block)` via
  `giArenaLoad`.

`scripting.rs::eval_world_map_script` evaluates real `worldMap.csb` bytecode
against a `create_context()`-aligned function table and live `globals_snapshot`,
wired into `show_world_map` alongside existing `POST /v1/world_map/choose`.
`native_dialog.rs::DialogArtwork` loads `WorldMap.xml` and the `8000` imageset,
and `draw_world_map` (called from `OpenPAL4Director::render` while
`session.world_map_open()`) renders `ditu` (`8000:map`) and unlocked
`Btn1..Btn21` buttons with hover/pressed states and click dispatch.

Validation: 132/132 `shared` `openpal4::` unit tests, 3/3 real-asset
`pal4_gameplay_data` tests executing original `worldMap.csb::init()` and
`worldMap.csb::Q02()` from `script.cpk`, `cargo check`, `cargo build`,
`cargo fmt --all -- --check`, `git diff --check`, and isolated live boot
(owned PID 37216, clean engine log, user files intact) passed.

### `ImgMission` quest preview artwork and Magic save/reload acceptance

`Pal4db.db` `Mission::PICTURE` values (e.g. `Z_10201`) resolve to PNG files
packed in `ui.cpk` under `/gamedata/ui/quest/<PICTURE>.png`.
`IPal4MenuState::mission_picture(index) -> Option<ComRc<ISprite>>`
(`crosscom/idl/openpal4.idl`, `yaobow/shared/src/openpal4/menu_state.rs`,
wired with `AssetLoader` in `director.rs::set_save_preview`) lazily decodes
and caches those PNGs via `SpriteUploader`, and `mission_menu.p7` renders the
returned sprite inside `ImgMission`'s authored rect.

Validation: `mission_tab_filters_active_missions_and_unlocked_stories_from_globals`,
`cargo check`, `cargo build`, `cargo fmt --all -- --check`, `git diff --check`,
and isolated live acceptance (owned PID 43914, 2560x1782) passed. Visual
inspection confirmed `Z_10201.png` inside `ImgMission` on tab 5 and live
Water spell `5000` (`冰咒`) learning on tab 3 (`0/14/14` -> `5/14/9`, `已学会`,
`EFE_WATER: 5`) persisting identically across save and reload on fixture slot 96.

### Equipment comparison with magic affinities and forged instances

`Pal4PersistentState::compare_equipment_stat` (delegated by
`IPal4MenuState::equipment_comparison_delta`) now mirrors `recalculate_player`:
projected stats retain `magic_investments` elemental affinity bonuses
(`EFE_WATER..EFE_EARTH`) and `forged_instances` bonuses on all non-replaced
equipment slots, while dropping any forged bonus on the slot being replaced by
a plain backpack candidate. This eliminates false negative deltas after learning
magic or forging unrelated gear.

Validation: `equipment_comparison_preserves_magic_affinity_and_unrelated_forged_bonuses`,
133/133 `shared` `openpal4::` tests, 3/3 real-asset `pal4_gameplay_data` tests,
16/16 `ui_host_smoke` tests, all 71/71 `pal4_game_menu_ui` tests, `cargo check`,
`cargo build`, `cargo fmt --all -- --check`, and `git diff --check` passed.

### Native Equipment `StaticProperty` stat line (`0x004d2410`)

Disassembly of `EquipmentWindow::updateDetails` (`0x00451664`) and its stat
formatter `0x004d2410` establishes the native `StaticProperty` (`[ebp+0x6c]`)
text for equipment: 19 integer stats (`GameString` `0x29..0x2b`, `0x0c..0x15`,
`0x42..0x47`) followed by 16 percentage rate stats (`GameString` `0x48..0x57`,
`val * 100` truncated to `i32` with `%`), formatted as `{label}+{val} ` (or
`{label}{val} ` when negative).

`GameplayCatalog::format_equipment_effect` (`gameplay.rs`) implements this exact
35-stat order using real `Pal4db.db` `GameString` labels, and
`Pal4MenuState::create_internal` (`menu_state.rs`) now populates `effects` for
all equipment definitions (previously only `properties` were populated, leaving
`StaticProperty` blank on Equipment tab 2).

Validation: real-asset `pal4_gameplay_data` (`3501` `"武+"`, `3586` `"防+"`),
133/133 `shared` `openpal4::` tests, `equipment_comparison` menu UI tests,
`cargo check`, `cargo build`, `cargo fmt --all -- --check`, `git diff --check`,
and isolated live acceptance (owned PID 49008, 2560x1782, visually confirming
`"武+10"` in `StaticProperty` for `木剑`, all real saves and `yaobow.toml`
hash-identical) passed.

### Native Property/Equipment `PropertyClassImage` left banners (`zi0:wupin` / `zi0:zhuangbei`)

Both `PropertyWindow.xml` and `EquipmentWindow.xml` author a placeholder `恢复`
image on `PropertyClassImage`. Original `PropertyWindow` (`0x004731ba..0x00473228`)
replaces it with `zi0:wupin` (`物品`) and `EquipmentWindow` (`0x004526e6..0x00452762`)
replaces it with `zi0:zhuangbei` (`装备`). `make_game_menu` (`game_menu.p7`)
now applies both `image("PropertyClassImage", 0, "zi0", ...)` overrides at boot.

Validation: `native_list_header_and_vertical_geometry_separate_paint_and_hit_origins`,
`cargo check`, `cargo build`, `cargo fmt --all -- --check`, `git diff --check`,
and isolated live acceptance (owned PID 52263, 2560x1782, visually confirming
`"物品"` on tab 1 and `"装备"` on tab 2, all real saves and `yaobow.toml`
hash-identical) passed.

### Native Equipment `StaticRoleName` calligraphic `zi0` images

Original `EquipmentWindow` sets `StaticRoleName` to `zi0:yuntianhe` (`0x00450e17`),
`zi0:hanlingsha` (`0x00450f00`), `zi0:liumengli` (`0x004510ab`), and
`zi0:murongziying` (`0x00450fee`). `make_game_menu` (`game_menu.p7`) now
captures those four `zi0` sprites and draws `equipment_role_names[self.role]`
in `StaticRoleName` (retaining plain-text fallback only when `texture == 0` in
headless synthetic tests).

Validation: `equipment_character_switch_rebuilds_cursors_and_scroll_but_preserves_category_and_stock`,
`cargo check`, `cargo build`, `cargo fmt --all -- --check`, `git diff --check`,
and isolated live acceptance (owned PID 53732, 2560x1782, visually confirming
native calligraphic `云天河` and `E`-switched `韩菱纱`, all real saves and
`yaobow.toml` hash-identical) passed.

### Cross-color rich-text runs in `text_at_native_sc` and `EA_LING_INFO`

`radiance/radiance_scripting/src/services/ui_host.rs::native_sc_text_runs`
(and `ui_host_recording.rs`) now parses PAL4's inline CEGUI/Oiram rich-text
tags (`<colour red=.. green=.. blue=.. [alpha=..]>`, `</colour>`, `<dcN>` /
`</dcN>`, `<br/>` / `<br>`, `<font ...>` / `</font>`) into per-character
color attributes before running `procSplitGlyph` / `reformatLines` /
`StableWidthText` spacing. Adjacent same-color glyphs coalesce when `extra == 0`
so plain single-color descriptions emit identical runs; cross-color forbidden
punctuation retains each character's own color, and unrecognized `<...>`
sequences are preserved literally.

`EquipmentDefinition` (`gameplay.rs`) now also loads `EA_LING_INFO` and
`format_equipment_effect` appends `\n({ling_info}) ` when non-empty, matching
`EquipmentWindow::updateDetails` (`0x00451669..0x00451726`).

Validation: 17/17 `ui_host_smoke` (including new
`native_sc_rich_text_parses_cross_color_runs_breaks_and_forbidden_punctuation`),
133/133 `shared` `openpal4::`, 3/3 real-asset `pal4_gameplay_data`,
2/2 `equipment_comparison` menu UI tests, `cargo check`, `cargo build`,
`cargo fmt --all -- --check`, and `git diff --check` passed.

### Adventure HUD leader HP/Rage arc gauges (`portrait.xml`)

Disassembly of `pal4_dump.exe` (`0x00478f77..0x00479080`) establishes the
top-right adventure HUD portrait's live leader gauges:
- `ImgHpMask` (`0x0047834b`): `zhujiemian0:hp0..hp9`, step
  `min(9, floor(hp / max_hp * 10.0))` (`0x843958` = `10.0f`).
- `ImgRageMask` (`0x00478392`): `zhujiemian0:mp0..mp9`, step
  `min(9, floor(rage * 0.1))` (`0x842e50` = `0.1f`; despite the `mp%d` image
  prefix, `0x0047904d` queries stat `8` = `rage`, not MP).

`game_menu.p7` now allows `ImgHpMask` and `ImgRageMask` in `allowed(kind == 3)`
and updates both in `prepare_portrait()` whenever the leader's step changes.

Validation: `native_portrait_opens_menu_and_native_close_consumes_input_at_multiple_sizes`,
`cargo check`, `cargo build`, `cargo fmt --all -- --check`, `git diff --check`,
and isolated live acceptance (owned PID 57052, 2560x1782, visually confirming
red `hp5` at 105/210 HP and blue `mp6` at 60/100 Rage around Tianhe's HUD
portrait, all real saves and `yaobow.toml` hash-identical) passed.

### Tab 0 `RoleStateWindow` interactive party-leader switching

`IPal4MenuState::set_leader(int role) -> bool` (`openpal4.idl`, `menu_state.rs`)
validates `role` is present in the party, updates `Pal4PersistentState::leader`,
and records a pending leader sync drained in `OpenPAL4Director::update`
(`director.rs`) via `Pal4VmContext::switch_leader_in_scene` (`vm_context.rs`),
which hides the previous visible protagonist, transfers its exact transform and
position to the new leader, and switches the active actor controller.
`game_menu.p7::paint_status` hit-tests present `RolePanel1..4` cards on tab 0
and keeps `self.role` synchronized with the newly selected leader.

Validation: 133/133 `shared` `openpal4::` tests, `cargo check`, `cargo build`,
`cargo fmt --all -- --check`, `git diff --check`, and isolated live acceptance
(owned PID 58669, 2560x1782, clicking `RolePanel2` on tab 0 switched `/v1/state`
`leader` from `0` to `1`, visually confirmed Lingsha standing at Tianhe's exact
Q01 pose and Lingsha's HUD portrait + `hp9`/`mp4` gauges, all real saves and
`yaobow.toml` hash-identical) passed.

### Adventure HUD minimap and scene-name plaque (`minimap.xml`)

PAL4's adventure HUD mounts `/gamedata/ui/layouts/minimap.xml` (`StaticScene`,
`ImgMinimap`, `BtnMinimap`) at the top-left of the 800x600 canvas alongside
`portrait.xml` at the top-right. Scene minimaps live in `scenedata.cpk` at
`/gamedata/scenedata/<scene>/<block>/MiniMap_0.png` and store `alpha = 0` on
all raw pixels (fog-of-war mask in the original renderer).

`IPal4MenuState` (`openpal4.idl`, `menu_state.rs`) now exposes
`scene_display_name() -> &str` (resolving `(scene, block)` via `catalog.scene_names`)
and `minimap_texture() -> Option<ComRc<ISprite>>` (lazily decoding and caching
`MiniMap_0.png` via `SpriteUploader`, normalizing all-zero alpha non-black pixels
to translucent `alpha = 200`, and skipping cache insertion before `loader`/`uploader`
initialization). `factory.p7` installs `minimap.xml` and `game_menu.p7` renders
the frame, translucent `ImgMinimap` texture, `StaticScene` label, and `BtnMinimap`
visibility toggle while the adventure HUD is active (`tab < 0 && available()`).

Validation: `app_factory_and_actor_controller_compile_with_menu_contracts`,
real-asset `pal4_gameplay_data` (3/3, verifying `Q01/Q01/MiniMap_0.png` decode
and `minimap.xml`), `cargo check`, `cargo build`, `cargo fmt --all -- --check`,
`git diff --check`, and isolated live acceptance (owned PID 62341, 2560x1782,
visually confirming translucent Q01 minimap inside `ImgMinimap` above the
`minimap.xml` compass bar and `"青鸾峰"` plaque, all real saves and `yaobow.toml`
hash-identical) passed.

### Forged equipment instance `StaticProperty` / `EditEquipmentAttr` parity (`0x00451664`, `0x004d2410`)

Disassembly of `EquipmentWindow::updateDetails` (`0x00451664..0x00451726`)
establishes that `0x004d2410` formats the equipment instance's combined stats
(base + forged bonuses) across all 19 integer and 16 rate fields, and appends
`EA_LING_INFO` wrapped in the exact native inline markup at `0x8a6e14` / `0x8a6e08`:
`<br/><colour red=0 green=0 blue=0 alpha=255>(...) </colour>`.

`GameplayCatalog::format_equipment_effect_for` (`gameplay.rs`) now combines
base `EquipmentDefinition::stats` with optional forged `bonus_stats` and
`extra_ling_info` (from `ForgedEquipmentInstance::magic_prescription`) using
that native markup. `Pal4PersistentState` exposes `equipped_item_at` and
`equipped_forged_instance`, and `IPal4MenuState::equipped_item_effect(role, position)`
(`openpal4.idl`, `menu_state.rs`) formats equipped forged instances for both
`ForgingWindow` (`forging_menu.p7`, `EditEquipmentAttr` in `锻造`/`注灵` modes)
and `EquipmentWindow` (`game_menu.p7`, `StaticProperty` for equipped detail).

Validation: 134/134 `shared` `openpal4::` tests (including
`forged_equipment_effect_combines_bonus_stats_and_native_ling_info`), 3/3
real-asset `pal4_gameplay_data`, targeted `pal4_game_menu_ui` (`forging` +
`equipment_comparison`), `cargo check`, `cargo build`, `cargo fmt --all -- --check`,
`git diff --check`, and isolated live acceptance (owned PID 65949, 2560x1782,
visually confirming Forging `锻造` `EditEquipmentAttr` rendering `武+25 暴击+25%`
above `剩余灵蕴：0  已锻造：1` for forged `木剑`, all real saves and `yaobow.toml`
hash-identical) passed.

### Adventure HUD minimap viewport panning (`MiniMap.df`) & player arrow (`actor.png`) (`0x0040c388`, `0x0040de60`)

Disassembly of `palColorMiniMapManager` (`0x0040c388..0x0040c39e`,
`0x0040de60..0x0040dfa4`) and inspection of `gamedata/scenedata/<scene>/<block>/MiniMap.df`
and `gamedata/ui/minimapIcon/actor.png` establish the native minimap projection:
`MiniMap.df` is a 32-byte binary header+layer0 (`count: i32`, `scale: i32`,
`max_x, max_y, max_z, min_x, min_y, min_z: [f32; 6]`). World position projects
to texture pixel coordinates `px = (world_x - min_x) / scale`,
`py = (world_z - min_z) / scale` (no Y-flip). The manager rejects positions
outside the half-open texture bounds before truncating both coordinates
toward zero (`0x0040de9d`–`0x0040df4b`, `0x0067441c`). The HUD crops a centered 1:1
`176×176` viewport (`view_x = px - 88`, `view_y = py - 88`) against a black
backdrop and draws the `16×16` golden player arrow
(`gamedata/ui/minimapIcon/actor.png`) centered in `ImgMinimap`.

`OpenPAL4Director::update` passes the leader's X/Z to `Pal4MenuState` before
the HUD tick. The menu state uploads only the cropped viewport on a texel
or mode change, retains the previous crop for out-of-bounds coordinates,
and falls back to the full texture if `MiniMap.df` is absent. `game_hud.rs`
draws that sprite and the centered `actor.png` arrow in `ImgMinimap`.

Minimap exploration is separate from the floor processor's RGB attribute
table. On an in-bounds refresh the manager calls the reveal brush only in
exploration mode 2 (`0x0040df5e`–`0x0040df75`); its constructor defaults to
that mode (`0x0040d97e`). `giSetMinimapExpmode(0)` selects mode 2 and
`giSetMinimapExpmode(1)` selects mode 1; other arguments leave it unchanged
(`0x005d3120`). The brush at `0x0040be50` preserves the authored
RGB bytes and updates only alpha. It writes 254 to the center, reaches 253
through radius 20, and fades to zero at radius 30. A controlled retail
raster run retained RGB `(17, 37, 77)` and produced alpha
`254, 253, 253, 227, 126, 25, 0` at distances `0, 1, 20, 21, 25, 29, 30`.
Updates accumulate by maximum alpha, clip to the image, and reject a
center at the exact width or height. OpenPAL4 applies that brush in
exploration mode and displays the authored RGB without masking or revealing
new texels in full-map mode. The draw branch reads the mode independently
of position refresh (`0x0040dba0`–`0x0040dc82`), so a mode change redraws a
held crop even while the leader's position is outside the map, without
revealing the held center. Masks are kept per scene block and layer during
the active playthrough; loading a save clears them.

The loader selects layer 0 when a block first loads (`0x0040e125`).
`giSetMinimapLevel` passes its zero-based index directly to the selector and
then refreshes from the current leader (`0x005d7a70`–`0x005d7abb`).
The selector ignores `-1` and rejects indices outside the loaded layer
array (`0x0040dcb0`–`0x0040dd43`); it does not select by the leader's Y.
Each 28-byte record in `MiniMap.df` pairs with `MiniMap_<index>.png`.
Seven surveyed blocks have multiple layers, including three distinct
projections in Q14/Q14B. OpenPAL4 processes level requests in order at the
next HUD position update. Retail also snapshots the active layer and,
in exploration mode, copies each layer mask (`0x0040e170`, called by
`0x0051dff7`). Restore checks the layer count before writing the masks and
then selects the saved layer (`0x0040e3d0`–`0x0040e439`, called by
`0x0051e0a0`). This proves the in-memory snapshot path, not whether those
masks are written to durable saves; OpenPAL4 does not serialize them yet.

An isolated OpenPAL4 Q01/Q01 replay moved 40 texels between two points and
returned to the start. The newly visited patch was black before the move
and visible on return; the starting patch was still visible from the second
position.

Validation: 135/135 `shared --features pal4 openpal4::` tests (including
`parse_minimap_df_and_compute_centered_and_clamped_viewports`), 3/3 real-asset
`pal4_gameplay_data` tests (verifying `Q01/Q01/MiniMap.df` `scale == 18` and
`gamedata/ui/minimapIcon/actor.png` `16×16`),
`app_factory_and_actor_controller_compile_with_menu_contracts`, `cargo check`,
`cargo build`, `cargo fmt --all -- --check`, and isolated live acceptance on
Q01/Q01 (owned PID 73156, visually confirming the non-stretched 176×176 Q01
minimap crop centered on the player's position `(-579, -421)` with the native
yellow `actor.png` arrow centered inside `ImgMinimap`, all user saves and
`yaobow.toml` hash-identical) passed.

### RoleStateWindow active-leader and hover highlight sprites (2026-04-17)

Disassembly of `RoleStateWindow` in owned `pal4_dump.exe` (`0x00473ef0..0x0047480c`
constructor, `0x00475500` hover state, `0x004759e0` idle state, `0x00475df0`
active/selected state, `0x004763e0` mouse-enter, `0x00476a80` click/activate)
establishes the three-state card highlight rules for `roleStateWindow/baise1..4`
and `roleStateWindow/RoleName1..4`:

- **State 0 (idle non-leader):** clears `baise%d` and draws `kuang0:renwuanniu1`
  / `renwuanniub` / `renwuanniuc` / `renwuanniud` on `RoleName%d`.
- **State 1 (hovered non-leader):** draws `kuang0:huangse` on `baise%d` and
  `kuang0:renwuanniu2` / `renwuanniu2b2` / `renwuanniu2c2` / `renwuanniu2d2` on
  `RoleName%d`.
- **State 2 (active party leader):** draws `kuang0:huose` on `baise%d` and
  `kuang0:renwuanniu3` / `renwuanniu3b3` / `renwuanniu3c3` / `renwuanniu3d3` on
  `RoleName%d`.

`game_menu.p7` now captures `status_glows` (`huangse`, `huose`) and
`status_names` (all 12 `renwuanniu*` sprites) via the visible `"RolePanel1"`
template window at startup, suppresses default `baise1..4` / `RoleName1..4`
layout draws in `allowed()` for `kind == 0`, and draws the state-driven glow
and name plaque in `paint_status()` after processing `RolePanel1..4` clicks
against `self.game.leader()`.

Validation: `role_state_window_tracks_active_leader_and_hover_highlights`
(covering `800×600`, `1600×900`, and `1600×1200` viewports for idle, hover,
leader-click switch, and reverse hover), `cargo fmt --all -- --check`, and
isolated live acceptance on Q01/Q01 with Tianhe + Lingsha in party (owned PID
76318, visually confirming `huose` + `renwuanniu3*` on the active leader,
`huangse` + `renwuanniu2*` on the hovered card, and live leader transfer when
clicking `RolePanel2`) passed.

### Adventure HUD minimap frame (`zyixiakuang1..8`), `zhuoxia1` z-order, centered `StaticScene`, and `M`-key toggle (2026-04-17)

Inspection of owned `gamedata/ui/layouts/minimap.xml`,
`gamedata/ui/imagesets/zhujiemian_0.imageset`, and `MiniMapWindow` in
`pal4_dump.exe` (`0x00478c90` `BtnMinimap`, `0x00478e00`/`0x00478e50` toggle)
establishes four Adventure HUD minimap details:

- `ImgMinimap` (`176×176`) carries an 8-piece border frame
  (`zhujiemian0:zyixiakuang1..8`, corners `13×11`, `12×11`, `13×4`, `12×4`) that
  hides together with the map texture when toggled off.
- `zhuoxia1` (`dikuang`, `BtnMinimap` `北` compass, `StaticScene`,
  `dituanniudi1`, `BtnSkill`, `BtnMarker`) sets `AlwaysOnTop="True"` at
  `y=144..203` and overlaps the bottom edge of `ImgMinimap` (`y=0..176`), so
  `ImgMinimap` + `actor.png` + `zyixiakuang1..8` must draw *before*
  `self.draw(..., self.minimap, 7, ...)` rather than after it.
- `StaticScene` specifies `HorzFormatting="HorzCentred"` and
  `TextColours="tl:FFFBFFD8 ..."`.
- Pressing `M` (`Key::M == 13`) toggles `minimap_visible` while the adventure
  HUD is active and available (`tab < 0 && self.game.available()`).

`game_menu.p7` now captures `minimap_frame` (`zyixiakuang1..8`) in
`install_minimap()`, draws `ImgMinimap` texture + `actor.png` + 8-piece frame
before `self.draw(c, self.minimap, 7, ...)`, centers `StaticScene` using
`self.minimap.color("StaticScene", 0..3)`, and wires `Key::M` in `tick()`.

Validation: `minimap_hud_m_key_toggles_visibility_only_when_hud_available`,
`role_state_window_tracks_active_leader_and_hover_highlights`,
`app_factory_and_actor_controller_compile_with_menu_contracts`,
`cargo check -p yaobow --all-targets`, `cargo fmt --all -- --check`, and
isolated live acceptance on Q01/Q01 (owned PID 80254, visually confirming the
8-piece `zyixiakuang1..8` border, unclipped circular `北` `BtnMinimap` compass
drawn on top of `ImgMinimap`, centered `#FBFFD8` `青鸾峰` `StaticScene`, and
clean `M`-key hide of map + arrow + border while keeping `zhuoxia1` intact; all
user saves and `yaobow.toml` hash-identical) passed.

### Adventure HUD `BtnSkill` per-leader field-skill icon switching (2026-04-17)

Inspection of owned `gamedata/ui/layouts/minimap.xml`,
`gamedata/ui/imagesets/zhujiemian_0.imageset`, and `pal4_dump.exe`
(`0x0047b04c..0x0047c0a3`, jump table `0x0047c1b4`) establishes the native
per-leader `BtnSkill` icon mapping (note the Mengli/Ziying swap matching
`tou1/tou2/tou4/tou3`):

- `role 0` (Yun Tianhe): `zhujiemian0:dituanniuxiangzi1` (Normal/Pushed),
  `dituanniuxiangzi1_2` (Hover) — gold beast trap
- `role 1` (Han Lingsha): `zhujiemian0:dituanniuxiangzi2` (Normal/Pushed),
  `dituanniuxiangzi2_2` (Hover) — red treasure chest
- `role 2` (Liu Mengli): `zhujiemian0:dituanniuxiangzi4` (Normal/Pushed),
  `dituanniuxiangzi4_2` (Hover) — purple incense burner
- `role 3` (Murong Ziying): `zhujiemian0:dituanniuxiangzi3` (Normal/Pushed),
  `dituanniuxiangzi3_2` (Hover) — blue sword crystal

`game_menu.p7` now tracks `minimap_role` (reset to `-1` in `install_minimap`)
and runs `prepare_minimap()` before `self.draw(c, self.minimap, 7, ...)` to
rebind `BtnSkill`'s Normal, Hover, and Pushed images whenever the active leader
changes.

Validation: `minimap_btn_skill_updates_icon_per_active_leader`,
`minimap_hud_m_key_toggles_visibility_only_when_hud_available`,
`cargo build -p yaobow`, `cargo fmt --all -- --check`, and isolated live
acceptance on M01/1 cycling leaders `0 -> 1 -> 2 -> 3` via `Tab` (visually
confirming all four distinct `dituanniuxiangzi{1,2,4,3}` icons live on
`BtnSkill`; all user saves and `yaobow.toml` hash-identical) passed.

### Equipment list forged-instance backpack preservation & preview parity (2026-04-17)

Inspection of owned `pal4_dump.exe` (`0x0044fea0` Equipment list builder,
`0x004c3ab0`/`0x004c3b00` in-team/out-of-team equipped filters, and
`OLDefaultItem` ctor `0x004b2c60`) confirmed native equipment rows operate on
per-instance equipment entries rather than dropping forged state when an item
moves to the backpack.

In `yaobow/shared/src/openpal4/states/persistent_state.rs` and
`yaobow/shared/src/openpal4/menu_state.rs`:

- Added `Pal4PersistentState::backpack_forged_instance(item_id)` selecting the
  highest-`id` unequipped `ForgedEquipmentInstance` for `item_id`.
- Updated `equip_from_inventory` to re-attach an unequipped forged instance
  before falling back to `recent_equipment`, preserving forged `bonus_stats`,
  `magic_prescription`, and potential across unequip and weapon/armor swaps.
- Updated `compare_equipment_stat` and `IPal4MenuState::item_effect` to include
  the unequipped backpack forged instance's `bonus_stats` and `ling_info` when
  previewing backpack equipment in the Equipment list.
- Updated `add_equipment` removal (`after < before`) to prune excess oldest
  unequipped `forged_instances` whenever `unequipped_forged.len() > after`,
  preventing discarded forged bonuses from leaking onto newly acquired plain
  copies while leaving equipped forged instances untouched.

Validation: `forged_equipment_survives_unequip_swap_preview_and_prunes_on_discard`,
`unequipped_forged_item_effect_reflects_forged_bonus_and_magic`, full 74-test
`pal4_game_menu_ui` suite, `cargo fmt --all -- --check`,
`cargo check -p shared -p yaobow --all-targets`, and `cargo build -p yaobow`
passed.

### `SmithWindow` and `MissionWindow` Native `MultiColumnList` Parity

Inspection of owned `pal4_dump.exe` (`0x00492dc0..0x00493340`,
`0x00496750..0x0049de00`), `SmithWindow.xml`, `MissionWindow.xml`, and
`zi_0.imageset` confirmed:

- `SmithWindow` sets left vertical banner `zuozi` to `zi0:zhuzao` (51×236,
  `0x004971ac`) instead of XML default `zi0:duanye`, and switches
  `StaticPrescriptionCaption` (92×20) per mode: `zi0:rongzhutupu` (Found),
  `zi0:duanyetupu` (Smithery), and `zi0:zhulingtupu` (AddMagic).
- `StaticEquipmentCaption` & `ButtonLeft`/`ButtonRight` (`0x0049a01e..0x0049a81a`,
  `0x00497680..0x00497c80`): in Found mode (`mode == 0`), `ButtonLeft`,
  `ButtonRight`, and `StaticEquipmentCaption`'s default XML image are hidden,
  the selected prescription's product name is drawn inside
  `StaticEquipmentCaption`, and the product's rotating 3D offscreen preview is
  rendered inside `ListEquipment`'s rect via `paint_preview_rect`; in
  Smithery/AddMagic modes (`mode > 0`), `StaticEquipmentCaption` switches to
  the active equipment's `zi0` category image (`jian`, `shuangjian`, `qing`,
  `toubufanju`, `shengtifangju`, `zhubufangju`, `peidaia`) or hides when empty.
- `ListPrescription` columns (`0x00498441..0x00498c5f`):
  - Mode 0 (Found): `0.50` `zi0:mingcheng` (37×17), `0.197` `zi0:leibie`
    (37×17), `0.197` `zi0:dengji` (37×17).
  - Mode 1 (Smithery): `0.50` `zi0:mingcheng` (37×17), `0.395`
    `zi0:xuyaoqianli` (73×17).
  - Mode 2 (AddMagic): `0.50` `zi0:mingcheng` (37×17), `0.395`
    `zi0:xuyaolingxu` (73×17).
- `ListEquipment` columns (`0x0049a9c4..0x0049ab4d`): `0.50` `zi0:mingcheng`
  (37×17), `0.395` `zi0:dengji` (37×17).
- `MissionWindow` `List` sets `ShowHeader="False"` (titled by `ImageLabel`
  `zi0:renwubiaoti` / `zi0:juqingzhangjie`), and both `SmithWindow` and
  `MissionWindow` lists use `OiramLook:MultiListSelectionBrush`,
  `gy0:xuanzhekuang`, `gy0:xian`, `gy0:xian2`, and `MultiList0` scrollbar
  sprites (`tiao`, `fangjiao*`, `hk1..3`, `hkl1..3`).

In `crosscom/idl/openpal4.idl`, `yaobow/shared/src/openpal4/menu_state.rs`,
`yaobow/yaobow/scripts/openpal4/forging_menu.p7`, and
`yaobow/yaobow/scripts/openpal4/mission_menu.p7`:

- Added `IPal4MenuState::prescription_need_potential(id)` and
  `IPal4MenuState::equipment_kind(id)`.
- Replaced fabricated yellow `fill_rect` row highlights in both
  `forging_menu.p7` and `mission_menu.p7` with native `MultiColumnList`
  row separators, column dividers, selection/hover brushes, and `MultiList0`
  scrollbars.
- Updated `forging_menu.p7` to set `zuozi` (`zi0:zhuzao`), switch
  `StaticPrescriptionCaption` per mode, paint native `zi0` column headers, and
  render all columns for `ListPrescription` and `ListEquipment`.
- Updated `mission_menu.p7` to respect `ShowHeader="False"` row geometry
  (`list.y + 4.0`).

Validation: `forging_tab_renders_native_captions_headers_columns_and_list_brushes`,
`mission_tab_filters_active_missions_and_unlocked_stories_from_globals`, full
75-test `pal4_game_menu_ui` suite, `cargo test -p shared --features pal4 --lib openpal4`,
`cargo fmt --all -- --check`, `cargo check -p shared -p yaobow --all-targets`,
and `cargo build -p yaobow`.

### Native `HelpWindow` (`HelpWindow.xml`) and `btnHelp` / `BtnHelp` Entry Points

Clean-room analysis of owned `pal4_dump.exe` (`0x004a7b70`, `0x004a80d0`,
`0x004a83e0`), `ui.cpk` (`HelpWindow.xml`, `gameInfo.xml`, `portrait.xml`),
and `database.cpk` (`Pal4db.db` `UI` enum and `HelpTips` table):

- `Pal4db.db` defines 11 `UI` enum categories (`0..10`) and 85 `HelpTips`
  rows (`ID`, `WINDOW`, `CLASS`, `TIPS`, `QUEST_ID`) across `WINDOW 0..9`
  (`WINDOW 10` has zero rows and is omitted).
- Visibility is gated by `0 <= ID < 256` and `QUEST_ID <= script_globals[0]`
  (main story plot ID), matching `Story_isUnlocked`.
- Unread categories and subtopics display `gy0:equiped` (`0x8a71ec` /
  `0x8b0314`); read tip IDs persist in `Pal4PersistentState::read_help_tips`.
- `TIPS` markup strips `<dc0>`/`</dc0>` and expands all 38
  `<image set=maimai0 name=.../>` inline icon tags to readable Chinese labels.
- `HelpWindow.xml` renders `List1` (categories), `List2` (subtopics),
  `EditInfo` (scrollable black SC body text with `LineSpaceExtent = 8.0`),
  `ImgDisusedMask` (shown when focus is in `List2`), `MultiList0` scrollbars,
  `gy0:xuanzhekuang` selection/hover brushes, `xian` row separators, and
  `BtnClose`.
- Wired both `portrait.xml` `BtnHelp` (in-world HUD, opens category `0` and
  blocks world input via `Pal4Session::help_open`) and `gameInfo.xml`
  `btnHelp` (in-menu top-right `?` button, mapping tabs `0..6` to categories
  `2, 3, 4, 5, 9, 6, 0`).

Validation: `help_window_opens_from_menu_and_hud_filters_by_plot_and_tracks_read_state`
in `yaobow/yaobow/tests/pal4_game_menu_ui.rs`, `cargo test -p shared --lib`,
`cargo fmt --all`, `cargo build -p yaobow`, and live isolated 2560x1782 visual
verification of `HelpWindow.xml` in `Q01` confirming native book frame,
tab-preselected `人物属性`, `gy0:equiped` unread orbs, `gy0:xuanzhekuang`
selection brushes, `MultiList0` scrollbars, and clean `【状态】` inline text.

### Native System Settings `SettingWindow1` (gameplay toggles) & `SettingWindow2` (game statistics)

Disassembly of `pal4_dump.exe` (`0x005cc200`, `0x0048073f..0x004807d0`,
`0x004815e0..0x00481718`, `0x0047fde9..0x00480690`) and inspection of
`layouts/SystemSetting.xml` + `Pal4db.db` (`GameString[156..167]`, `Monster`)
establish the remaining two Settings sections (`mode == 2`):

- **`SettingWindow1` (gameplay radio toggles):** 4 radio groups persisted in
  `Pal4PersistentState` with native `0x005cc200` defaults:
  - `auto_battle` (`kind=0`, default `0`; `GameString[33]`): `1`=`BtnAuto1` (开), `0`=`BtnAuto2` (关), `2`=`BtnAuto3` (询问).
  - `battle_seq` (`kind=1`, default `2`): `0`=`BtnSeq1` (显示我方), `1`=`BtnSeq2` (显示敌方), `2`=`BtnSeq3` (显示全部).
  - `show_intro` (`kind=2`, default `1`): `1`=`BtnIntro1` (开), `0`=`BtnIntro2` (关).
  - `clip_distance` (`kind=3`, default `1`): `0`=`BtnClip1` (远), `1`=`BtnClip2` (近).
  Clicking a radio button renders `draw_selected_texture_com_id` (`olSelectedImage`
  red checkmark) on the same frame without invoking `save_audio_settings()`.
- **`SettingWindow2` (游戏统计 / game statistics):** `StaticInfo1..12` formatted
  from `Pal4db.db` `GameString[156..167]` (plot completion %, defeated monster
  species %, collected equipment/property %, opened chests / `123.0` %, battle
  win/flee ratios, and 5 battle-grade counters; `StaticInfo13..14` unused).
- Moved sidebar mode-switch and `SettingWindow1` hit-tests ahead of `self.draw(...)`
  in `system_menu.p7` so switching to Settings and toggling radio buttons take
  effect on the click-release frame without a 1-frame overlay flash.
- **Native `SettingWindow1` keyboard focus graph (`0x0047f38a..0x0047f47a`,
  `0x004818f0..0x00481bd0`):** Down from `ScroolAudio2` enters `SettingWindow1`
  at the first unselected button starting from `BtnSeq1` walking right; Up/Down/Left/Right
  traverse the 10-node 2x5 graph (`BtnSeq1..3`, `BtnClip1..2` on row 0; `BtnAuto1..3`,
  `BtnIntro1..2` on row 1, preserving native `0x0047f402` `BtnIntro2.up -> BtnAuto3`),
  skipping already-selected (`+0x4b2`) buttons; Up past the top row returns focus
  to `ScroolAudio2`; Enter (`DIK_RETURN` / key `44`) activates the focused button;
  the focused node renders its native hover art (`+0x4b1`).

Validation: `system_settings_renders_gameplay_toggles_and_statistics`,
`system_settings_keyboard_focus_traverses_setting_window1_graph`,
`system_audio_arrow_keys_focus_visible_sliders_and_step_ten_percent_without_bypassing_capture`,
`system_audio_thumbs_use_native_size_travel_hover_and_captured_art_without_an_extra_track`,
`system_audio_settings_entry_and_reentry_activate_music_focus_without_changing_gains`
(plus 10 other `system` tests in `pal4_game_menu_ui`), 30/30 `shared --lib` tests,
`cargo fmt --all`, `cargo build -p yaobow`, and live isolated 2560x1782 visual
verification in `Q01` confirming zero 1-frame flash on Settings entry, native
default checkmarks, all 4 radio groups toggling immediately, aligned
`StaticInfo1..12` table rows, and keyboard focus highlight/skip/slider return.

### Normal-Category Equipment Oldest-First Grant/Bag Ordering

Disassembly of owned `pal4_dump.exe` (`0x004c3fc0..0x004c4185` bag storage,
`0x004c4052`/`0x004c5470` binary search by instance handle `[item + 0x190]`,
`0x004c4150` `0..count` iteration, and `0x00450264..0x00450c75` 4-vector
partition in `EquipmentWindow` builder `0x0044fea0`) confirmed:

- Normal-category equipment bags are stored in ascending monotonically
  increasing instance-handle order (**oldest-first original grant order**).
- Equipping, swapping, or unequipping an item does not change its instance
  handle or move it to the end of its category bag; its original grant position
  is preserved until all copies (backpack and equipped) are removed.
- `0x00450264..0x0045079f` partitions into `vec_equipped` (bag order),
  `vec_eligible` (`limit <= role_level`, ascending `limit` via `0x00453660`,
  preserving oldest-first ties), `vec_underleveled` (`limit > role_level`,
  ascending `limit` via `0x00453660`), and `vec_incompat` (`limit == 0`,
  unsorted oldest-first bag order).

In `yaobow/shared/src/openpal4/states/persistent_state.rs` and
`yaobow/shared/src/openpal4/menu_state.rs`:

- Added persisted `Pal4PersistentState::equipment_acquisition_order: Vec<i32>`
  and `equipment_inventory_ids()` returning oldest-first grant order filtered
  to `equipment_count > 0` (with deterministic ascending fallback for untracked
  IDs).
- Updated `record_equipment_grant` and `change_equipment_count` so additional
  copies, equips, swaps, and unequips preserve original grant order, removing
  an ID only when both backpack count is 0 and no player has it equipped.
- Updated `Pal4MenuState::inventory_ids(tab == 2, category >= 0)` to iterate
  `session.state().equipment_inventory_ids()` instead of sorting by definition
  ID.

Validation: `equipment_acquisition_order_preserves_oldest_first_across_equip_unequip_and_reload`
(24/24 `persistent_state` tests with `--features pal4`),
`new_equipment_preserves_oldest_compatible_ties_and_newest_incompatible_rows`,
`equipment_comparisons_use_native_signed_runs_and_retained_detail_lifecycle`,
`equipment_equip_rebuilds_browsing_but_retains_equipped_details_until_hover_changes`,
`equipped_name_unequip_restores_scroll_and_hover_index_without_retaining_selection`,
`cargo fmt --all`, `cargo check -p shared --features pal4 --all-targets`, and
`cargo build -p yaobow`.

### M07 Dust Host (`H_077`) and `M07/4` `[16, 0, 20, 15, 15]` Controllers

`world_effect.rs` now hosts finite, nonstored `H_077` dust effects alongside
stored `H_168` strip effects, and `quake_motion.rs` / `mechanisms.rs` /
`scene.rs` admit the complete `M07/4` `MO004` (`dust01`, `dust02`) and
`MO005` (`dust03`, `dust04`) activation controllers:

- **Native `GameObjectEffect::SetActive` (`0x59bc7e..0x59bd20`):**
  `SetActive(true)` cancels any active handle (`0x639a80(1)`), creates a new
  effect with `times = [esi + 0x1f0]` (`1` for `H_077`), attaches the owner
  frame (`0x639710`), and starts (`0x639a10`); `SetActive(false)` stops it
  (`0x639b60`). Nonstored `STORE=0` `H_077` effects are excluded from
  `effect_activations` save persistence and restore (`ObjectEffect::is_stored`).
- **Finite `H_077` rendering (`world_effect.rs`, `effect_particles.rs`,
  `vm_context.rs`):** `DustHost` pre-allocates `max_prt * 4` vertices and
  `max_prt * 6` indices per particle emitter (`P_01`, `lz`) plus the `yzt3`
  cylinder draw, updates billboard quads in-place via
  `ParticleRuntime::write_billboard_vertices(camera_right, camera_up, &mut vertices)`
  (zeroing unused slots so no GPU buffers are reallocated per frame), retires
  finished instances to an `idle` pool for replay reuse, and hides all owned
  roots on unload.
- **`M07/4` `[16, 0, 20, 15, 15]` controllers (`quake_motion.rs`,
  `mechanisms.rs`, `scene.rs`):** `QuakeMotionKind::ActivateEffects` admits
  `RESEARCH_NUM == 1`, `STORE == 1`, `wc001` looping sound
  (`MOVE_SOUND_TIME == -1`), 1.5s linear drop, 1.5s finite camera quake
  (`amplitude=20`, `frequency=55`), and two Task 15 target activations
  (`ACTIVE_OBJECT_CTRL == 1`, non-empty `ACTIVE_OBJECT_NAME`), ignoring
  leftover `MO005` `touch_other_*` editor properties. `scene.rs` fails closed
  (`motion.render_ready = false`) if any Task 15 target lacks an admitted
  `ObjectEffect`.

Validation: `quake_motion` (5/5), `world_effect` (6/6), `effect_particles`
(4/4), and full `openpal4::` shared library tests pass; `yaobow` builds with
`--no-default-features --features pal4,agent`. Live authenticated `M07/4`
acceptance verified `MO004` (`Y 552.16 -> 244.16`, `dust01`/`dust02`) and
`MO005` (`Y 490.67 -> 244.17`, `dust03`/`dust04`) drop, finite quake,
screenshot readback, single-use exhaustion (`remaining: -1`), save/reload
pose persistence with `effect_activations: {}` (nonstored `dust01..04`
excluded), and zero `H_077`/error/panic log lines. Owned process, temporary
save slot 98, and session artifacts were removed.

### M14 Effect Walls (`H_187`) and `M14/3` Flat Controllers (`ctrl_flat01`/`ctrl_flat02`, `flat01`/`flat02`)

`world_effect.rs` and `effect_particles.rs` now host stored `H_187` effect
walls (`wallA..wallF` in `M14/3`), and `flat_motion.rs`, `mechanisms.rs`,
`traversal_controller.rs`, `vm_context.rs`, and `director.rs` admit and execute
the complete `M14/3` floating-platform controllers:

- **`H_187` particle walls (`effect_particles.rs`, `world_effect.rs`):**
  `ParticleSpec` supports cylinder emission (`EmitAreaKind::Cylinder`),
  additive blending (`BlendMode::Additive`), camera-facing PTank quads,
  vertical gravity (`gravity`), `emit_gap >= 0`, and optional rotation/color
  keys. `WallHost` hosts the two continuous `H_187` emitters (`lz1`, `lz2`,
  `HY\spark2.dds`, `STORE=1`, `EFFECT_TIMES=-1`) with pre-allocated billboard
  buffers, `effect_activations` save/restore, and clean unload retirement.
- **`flat01`/`flat02` 6-task motion (`flat_motion.rs`, `mechanisms.rs`):**
  Admits the `[16, 0, 0, 15, 15, 15]` `FLOAT` program (`touch_type=0`,
  `STORE=1`), running two timed `Task 0` rise legs with non-looping
  `WE136` / `WJ048` (`move_sound_time=1`, verified at `pal4_dump.exe`
  `0x0059521d..0x00595248`: `< 0` clamps to `0` infinite loop, `1` plays once)
  followed by three `Task 15` deactivations (`wallA..wallC` / `wallD..wallF`),
  with full cursor/pose save-restore.
- **`ctrl_flat01`/`ctrl_flat02` 9-task controllers (`traversal_controller.rs`,
  `vm_context.rs`, `director.rs`):** Admits `[13, 16, 0, 11, 17, 12, 15, 2, 14]`
  (`TraversalKind::Flat`), supporting both `wait_mode=1` (`ctrl_flat01`) and
  `wait_mode=2` (`ctrl_flat02`) `Task 17` (`touch_other_wait=1`), per-controller
  sound looping (`WE016` `sound_time=1` vs `we016` `sound_time=-1`), `Task 15`
  stored dummy-flag activation (`flag01`/`flag02`, persisted via
  `flag_activations`), and `Task 2` `func7002` dispatch via
  `vm.start_task_script`, with fail-closed preflight checking the linked
  `FlatMotion`, all three wall targets, both flat sounds, camera, and script.

Validation: `effect_particles` (5/5), `world_effect` (7/7),
`traversal_controller` (4/4 including original `M14/3` GOB/CAM/CSB), and full
`shared` (`--no-default-features --features pal4`) tests pass; `yaobow` builds
cleanly. Live authenticated `M14/3` acceptance verified `ctrl_flat01`
(`Y -51.95 -> -55.95`, `flat01` `Y -357.04 -> -316.04`, `wallA..C` disabled),
`ctrl_flat02` (`Y -57.34 -> -59.34`, `flat02` `Y -362.04 -> -316.04`,
`wallD..F` disabled), save/reload persistence of all 12 objects, single-use
exhaustion (`HTTP 409` on re-interact), and zero error/panic log lines. Owned
process, temporary save slot 98, and session artifacts were removed.

### Clipped stored silent rollback (`Q04/Q04CY/MO003`) & script ambush chest (`M14/1/item209`)

- **`Q04/Q04CY/MO003` (`[16, 0, 6]`):** Admitted in `mechanisms.rs` as a silent
  non-floating rollback with `CLIP=1`, `STORE=1`, and `AUTO_DISAPPEAR=1` paired
  with `RESEARCH_NUM=-1`. Native `GameObjectMachine::Update`
  (`0x0059f0cb..0x0059f0f1`) only triggers disappearance when `research_num`
  reaches `0`, so unlimited `RESEARCH_NUM=-1` never disappears. `CLIP=1`
  non-floating motions start with `render_ready = false` until `scene.rs`
  enables camera-clipping on the loaded mesh.
- **`M14/1/item209` (`[3, 2]`):** Admitted in `rewards.rs` as a stored
  (`STORE=1`, `RESEARCH_NUM=1`, `MARKER=4`) chest running `OM07` opening
  animation followed by non-waiting `Task 2` (`script_wait=0`) callback
  `M14.csb::func7001` via `Pal4VmContext::queue_task_script`.
- **Scripted reward census:** Across 271 shipped `GameObjs.gob` files, all
  484 tag-7 pickups have empty research callbacks. Among machines with
  marker 4 or a task 7–9 grant, `item209` is the only one with a research
  callback or a type-2 script task (the latter, with no research callback).
  The shipped-asset fixture checks its admission and resolves the callback
  bytecode to two `giMSTBlendIn` calls. This bounds direct scripted reward
  objects only; it does not cover rewards buried in general scene scripts
  or demonstrate in-game execution of the ambush.
- **`giMSTBlendIn` (`0x5e6b10`) & `giMSTBlendOut` (`0x5e6920`):** Implemented
  in `scripting/world.rs` matching `giNPCBlendIn`/`giNPCBlendOut`: `giMSTBlendIn`
  immediately shows/enables the named field monster (`set_monster_visible`) and
  optionally yields for `duration` when `sync != 0`; `giMSTBlendOut` yields for
  `duration` (when `sync != 0`) and hides/disables the field monster.

## Combat system (native binary verification)

Clean-room inspection of `Pal4db.db`, `combatDb.db`, and `pal4_dump.exe`
establishes the native PAL4 combat data model, formula configuration, skill
function dispatch table, and AngelScript syscall signatures:

### Combat database tables (`database.cpk`)

- **`CombatFormulaConfig` (32 rows, `ID` 1..32):** Loaded by `0x004cf160` into
  a 32-float array (`[this + 0x00..0x7c]`) accessed via `0x004cf370(index)`
  (0-based, `index = ID - 1`).
- **`CombatPrize` (2 rows, `KEY` 0 = per-event delta, `KEY` 1 = per-category cap):**
  26 `EST_*` scoring categories plus `BASE` (`0`), `PRIZE_S` (`230`),
  `PRIZE_1` (`180`), `PRIZE_2` (`130`), `PRIZE_3` (`80`).
- **`DropProperty` (6 rows):** Random grade-bonus item IDs (`3000..3005`).
- **`CombatScene` (58 rows):** Maps `(WORLD, FLOOR)` to `COMBAT_SCENE` arena
  pack name under `gamedata/PALWorld/CombatWorld/<scene>.cpk`.
- **`Monster` (126 rows, 91 cols):** Base stats (`CA_*`, `EFE_*`), race,
  `IS_BOSS`, `AI_TYPE`, 6 `MONSTER_MAGIC_1..6` IDs, elemental/physical
  additional/extract/react rates, 13 status immunities, stealable item/money,
  4 drop slots `(MDT_i_ID, MDT_i_RATE)`, money range, rage gain/initial values,
  5 wounded sounds, death VFX, `ACTTYPE`, and `COUNT` (save-stat tracking).
- **`Stunt` (218 rows, 32 cols):** Character & enemy stunts (`ID`, `NAME`,
  `AI_CMD_TYPE`, `TARGET`, per-role level limits, `ATTACHED_SKILL`,
  `CONSUMED_RAGE`, up to 5 consumed items, `CONSUMED_MONEY`, `NEED_PROP_ID`,
  `SKILL_DEPENDED`, `ACTTYPE`, `HIT_EXTRA`, animation/VFX/weapon model).
- **`Skill` (700 rows, 21 cols):** Effect rules (`TYPE`, `TRIGER`, `EXIST_TIME`,
  `FUNCTION`, `SKILL_PARAM_1..9`, `ATTACHED_SKILL`, `MUTEX_ID`, `STATUS_ID`,
  sustained/target VFX and bind hooks). Exactly **30 distinct `FUNCTION` IDs**
  are used across all 700 rows, registered in `0x005890d0..0x005895d0`:
  `9000` (`0x57eef0`), `9001` (`0x57ef60`), `9100` (`0x57f010`),
  `9105` (`0x57f220`), `9106` (`0x57f260`), `9107` (`0x57f360`),
  `9108` (`0x57f440`), `9109` (`0x57f500`), `9110` (`0x57f520`),
  `9111` (`0x57f540`), `9114` (`0x57f6c0`), `9115` (`0x57f700`),
  `9116` (`0x57f840`), `9117` (`0x57fa50`), `9118` (`0x57fbe0`),
  `9119` (`0x57fd10`), `9123` (`0x57feb0`), `9124` (`0x57fee0`),
  `9125` (`0x57ff30`), `9126` (`0x580090`), `9127` (`0x580220`),
  `9130` (`0x580330`), `9131` (`0x580380`), `9132` (`0x5803c0`),
  `9133` (`0x5803f0`), `9134` (`0x5804f0`), `9135` (`0x580560`),
  `9136` (`0x5805a0`), plus map-only `9120`/`9121` (`0x4ee840` no-op in combat).
- **`AiConfig` (31 rows) & `AiProperty` (992 rows):** Per-`AI_TYPE` HP/death/bout
  thresholds and `(TEAM_STATE, ENEMY_STATE)` action/target probability rows.
- **`combatDb.db` (`CombatTranslation`, 229 rows):** English-to-Chinese combat
  enum and log-message translations.

### Verified core formulas (`pal4_dump.exe`)

- **Action-bar fill duration (`0x0057cd60`):**
  `max(0.01, cfg[10] - speed * cfg[11])` = `max(0.01, 4500.0 - speed * 4.0)` ms.
  Initial progress (`0x00527f6d..0x00528000`) is uniform in `[cfg[24], cfg[25]]`
  (`0.35..0.90`).
- **Element counter cycle (`0x0057c1e0`):** `counter(e) = (e + 1) % 5`
  (`0` Water -> `1` Fire -> `2` Thunder -> `3` Wind -> `4` Earth -> `0` Water).
- **Magic damage (`0x0057c790`, called by `fn 9116` at `0x0057f840`):**
  `base = caster.will * power * cfg[5]` (`1.6`);
  `elem = 1.0 + 0.01 * (caster.efe(e) + target.efe(counter(e)))`;
  `dmg = max(0, base * elem * rand(cfg[6], cfg[7])) * caster.magic_atk_mult`;
  `reflect = dmg * target.react(e + 1)`;
  `dmg = dmg * (1.0 - target.extract(e + 1))`;
  if `target.defending`, `dmg *= 0.5` (`0x0057cdd0`).
- **Physical / stunt damage (`0x0057c1f0` / `0x0057c940`, `fn 9117` at `0x0057fa50`):**
  `base = max(0, caster.physical * cfg[0] - target.toughness)`;
  multiplied by random factor `[cfg[1], cfg[2]]` (`0.9..1.1`, basic attack) or
  skill `power` (`fn 9117`), `caster.phys_atk_mult`, `caster.race_atk_mult(target.race)`,
  target physical extract/react (`index 0`), defending `0.5`, and basic-attack
  physical/elemental additional damage.
- **Crit rate (`0x0057ca50`):**
  `clamp(cfg[22] + (attacker.lucky - target.lucky) * cfg[4] + attacker.additional_critical, 0, 1)`
  (`0.05 + 0.002 * delta_lucky + extra`).
- **Hit rate (`0x0057cb40` / `0x0057cc00`):**
  `clamp(cfg[19] + (attacker.level - target.level) * cfg[20] + (attacker.speed - target.speed) * cfg[21] + attacker.additional_hitting, 0, 1)`
  (`0.9 + 0.02 * delta_lv + 0.003 * delta_spd + extra`); roll adds skill `HIT_EXTRA`.
- **Block / fend-off (`0x0057cd00`):** `target.fend_off + 0.01`.
- **Flee rate (`0x0057cc60`):** `min(1.0, cfg[9] * (party_avg_speed / enemy_avg_speed))` (`0.4 * ratio`).
- **Protect / 援护 (`0x00538993..0x005389fe`):**
  `favor / cfg[12] * cfg[13] + cfg[14] + (0.05 if target_is_female_or_role1 else 0.10)`.
- **Joint attack / 合击 (`0x005578a2..0x005578ff`):**
  Probability `cfg[15]` (`0.25`) when partner action bar `>= cfg[16]` (`0.75`).
- **EXP settlement (`0x005723dc..0x00572493`):**
  Reserve members multiply by `cfg[30]` (database ID 31, `0.9`); Automatic
  Battle multiplies by `cfg[31]` (database ID 32, `0.9`), gated by the same `+0x204` flag that skips
  the arena EFT group (`0x00572413` → `0x005746d0`). Yaobow keeps this
  multiplier for its manual Quick Combat as well. The last-hit actor
  multiplies by `1.0 + cfg[29]` (`1.01`);
  dead members or level `>= 99` receive `0` EXP.

### AngelScript combat syscalls (`pal4_dump.exe`)

- `void giAddCombatMonster(int monster_id, int count_or_slot)`
- `void giConfigCombatParam(bool must_win, int round_limit, int monster_id, int end_result)`
- `void giConfigCombatBgm(string &in bgm)`
- `void giConfigCombatCamera(string &in camera)`
- `void giConfigCombatGroundCamera(string &in camera)`
- `void giConfigCombatVipMonster(int monster_id)`
- `void giStartCombat(string &in combat_scene)`
- `void giMonsterStopPursuit()`, `void giMonsterSetHide(string &in, bool)`, `void giMonsterSetVisible(string &in, bool)`

### Compound quake machines (`[20]`, `[21]`, `[20, 21]`, `[20, 1]`, `[20, 1, 21]`)

`camera_quake.rs`, `mechanisms.rs`, `persistent_state.rs`, `scene.rs`, and
`vm_context.rs` now admit all 17 original PAL4 quake machines across 12 scenes
(the two existing `M19/2` singletons `MO006`/`MO009`, `M17/5:quake`, and all 14
compound `[20, 21]`/`[20, 1]`/`[20, 1, 21]` sources):

- **Native scheduling (`pal4_dump.exe`):** `GameObjectMachine::Update`
  (`0x0059f000..0x0059f10f`) and `TaskGroup::Update` (`0x005ec0b0..0x005ec15b`)
  support `wait_mode` `1` (predecessor finished and `(clock - pred_end) > wait`),
  `2` (`clock >= wait`), and `3` (immediate `mov al, 1; ret` at
  `0x005ebeaf..0x005ebeb4`, used by `Q06/Q06H:Jeffect001` task 0 via
  `MotionTaskClock::advance_immediate`). `auto-disappear` (`+0x190`,
  `0x0059f0cb..0x0059f0f1`) fires only when `research_num` (`+0x198`) reaches
  `0`; `GameObjectMachine::Update` does not require `visible`.
- **Sound ownership (`GOMTaskRotate`, `vt=0x0084c068`):** `OnStart`
  (`0x00625dd0`) starts the authored rotate sound (`-1` loop, `1` one-shot)
  and `OnEnd` (`0x00626419..0x00626439`) stops its owned sound handle.
  `ObjectQuake` owns its `AudioSource` with `Drop` cleanup and participates in
  `stop_object_motion_sounds`.
- **Lifecycle & persistence:** Supports `AUTO_TOUCH` (`M03/3:MO001`,
  `M17/5:quake`), `STORE` (`quake_exhausted` in `Pal4PersistentState`, restored
  by `restore_object_quakes`), `RESEARCH_NUM` `-1 | 1`, `AUTO_DISAPPEAR`
  (`M06/1B:Jeffect001`, `M13/1:Jeffect011`), and `enable_object` -> `set_active`.

Validation: all 9 `camera_quake` unit and original-asset tests (covering all 17
sources) and the full `shared` PAL4 library suite pass. Live authenticated
`M14/3:Jeffect003` acceptance verified start (`HTTP 200`), busy rejection while
running (`HTTP 409`), repeat after settlement (`HTTP 200`), and zero error/panic
log records; owned process and temporary files were removed.

### Multi-stage repeating timers (`M10/10`: `calCloseDoor`, `calOpenDoor`, `calTreasure`)

`mechanisms.rs`, `persistent_state.rs`, `vm_context.rs`, and `director.rs` now
generalize `ObjectTimer` from 2-task `[19, 2]`/`[19, 15]` programs to arbitrary
multi-stage alternating `Task 19` (`TimeWait`), `Task 2` (`Script`, both
`script_wait=0` and `script_wait=1`), and `Task 15` (`Activate`) programs:

- **`M10/10` admission:** Admits `calCloseDoor` (`[19, 2, 19, 2, 19, 2]`,
  `func7010..func7012`), `calOpenDoor` (`[2, 19, 2, 19, 2, 19]`,
  `func7007..func7009` with `script_wait=1` on `func7009`, which does not
  hold the group for the qualified callback), and `calTreasure`
  (`[19, 2, 19, 2, 19, 2, 19]`, `func7013..func7015`). Extends
  `ObjectTimer::action_available`'s allowlist with the five already-implemented
  sysfns used by `M10.csb` (`giOBJBlendOut`, `giOBJBlendIn`, `giGOBSetPosition`,
  `giObjectDoAction`, `giGOBMovment`).
- **`M11/1/auto_weather` & random-range `Task 19` (`pal4_dump.exe`):**
  Native `Task 19` (`0x005a0902` -> `0x00667630`) samples uniformly in
  `[TIME_WAIT_MINVAL, TIME_WAIT_MAXVAL]` per cycle and ignores `EXPT_TIME`.
  `ObjectTimer` now supports `AUTO_TOUCH=0` (manual/script touch via
  `giGOMTouch`, not auto-started on `set_active`) and random `[min, max]`
  waits, admitting `M11/1/auto_weather` (`15..40s` -> `M11.csb::func7001`).
  `giPlayerRandomPosition` and `giPlayerCurrentRandomPosition` (`0x005d5550`)
  are also wired: up to 100 random offsets in `[-1, 1]^3` scaled by
  `rand_range(min_dist, max_dist)` snapped to walkable floor within `±100`
  vertical units.
- **Native `STORE=1` persistence (`pal4_dump.exe`):** `GameObjectMachine::Load`
  (`0x005a2090..0x005a227f`) does not serialize `TaskGroup` timer clocks; it
  restores `active` via `SetActive` (`vtable+0x9c`, `0x005a1990`), which resets
  task groups and auto-starts active `AUTO_TOUCH` machines. `timer_activations`
  in `Pal4PersistentState` persists and restores stored timers' `active` flag
  via `persist_timer_activation` / `restore_timer_activations`.

Validation: all 4 `timer` unit/original-asset tests (including
`multi_stage_timer_waits_for_script_and_repeats_all_stages` and
`original_m10_10_multi_stage_timers_admit_all_three_and_schedule_natively`) and
all 227 `shared` PAL4 library tests pass. Live authenticated `M10/10` acceptance
verified `calOpenDoor` (`door02` blended out), `calTreasure` multi-stage
rotation (`treasure02` -> `treasure03`), `timer_activations` save/reload
restoration (`calOpenDoor` disabled across reload), and zero error/panic log
records; owned process and temporary files were removed.

#### `GobObjectType::OBSTACLE` (Type 10), `Task 22` (`moveAndSelfRot`), and Final Link Controllers

Clean-room disassembly of `GameObjectObstacle` (`pal4_dump.exe`, vtable
`0x0084a1a0`, `ReadProperties` `0x005a4930`, `Update` `0x005a3fd0`,
`ApplyEffect` `0x005a4550`, damage `0x00426500`) and
`palGameOMTask_moveAndSelfRot` (`Task 22`, vtable `0x00849878`, `Start`
`0x00595b10`, `Update` `0x00595d60`) parses all 237 `OBSTACLE` entries
across 10 blocks (`M10/1`, `M10/10`, `M14/1`, `M14/3`, `M17/1`, `M17/3`,
`M17/5`, `M18/1`, `Q06/Q06Q`, `Q06/Q06QY`). Parsing is not admission:
the M14 lava controllers remain gated as described above. The M17/1 and
M17/3 `ctrlr` controllers also fail closed: a compound task-22 obstacle
is not an admitted link target until the linked launch, effect, and player
contact cycle is verified. Standalone obstacle and projectile admission
is unchanged.

**M17/1 linked-cycle fixture and remaining evidence.** The original
`GameObjs.gob` has eleven nonwaiting task-17 links on `ctrlr`, starting
with `cookie01_1`. That target has tasks `16,22,6`, a fixed 3-second
launch interval and warning `H_167`. Its linked `cookie01_2` has a single
task 22: `direct=1`, distance 350, duration 0.4 seconds, and `H_168` with
count `-1`. The launcher has zero thrust; a launcher overlap is not a
positive damage fixture. The projectile authors thrust 30, trigger radius
56 and a type-2 damage effect.

The decoded `M17.csb` sends `M17_1_init` to `func2001` at progress
`131300`. That branch references `MC001` and track `001` at offsets
`0x0322` and `0x0392`. The packed `MC001.cam` decodes to tracks
`001`, `002`, `003`, `004`, `005`, `007`, and `008`; `001` is instant.
The separate `1.evf` script hooks are `ev_M17_1_2` → `func1001` and
`ev_M17_1_3` → `func1009`. These establish authored story inputs, not
camera ownership or leader controller activity during a launcher scan.

No live retail field replay is available for this fixture. A matched
capture needs per-scan deltas, story/camera phase, and the bound leader's
pose and active/lock state, starting before `ctrlr` touches `cookie01_1`.
It must show the launcher pose and countdown through outbound and
rollback; `H_167` attachment and retirement relative to projectile
property read, relocation and touch; `H_168` startup and drain; and the
projectile pose actually used for range/latch evaluation, including a
positive contact with its status/HP event. Continue through projectile
settlement and the launcher's generated reset, cleanup, and first
re-armed primary scan. The existing original-asset tests establish
isolated task-22/rollback behavior and the closed link gate, not that
interleaved sequence. Until it can be matched against the port, both
`ctrlr` controllers remain gated.

- **Visibility (`selfvisible`):** `PAL4_GameObject-obstacle_selfvisible`
  defaults to `1`; `0` hides the placeholder mesh while keeping the obstacle
  enabled (`lava*`, `gravitation*`, `burning*`, `patch*`, `cookie*_2`).
- **Timed obstacle damage:** In both binaries, type 2 goes through
  `0x004262c0`, which ignores another application while its controller
  slot is active. Admission applies one immediate hit. The tick at
  `0x004263e0` expires the slot before considering periodic damage, applies
  at most one hit per update, and resets the interval clock to zero
  rather than carrying overshoot. For stock M17/1 `cookie01_2`, duration
  and interval are both one second, so it only deals the immediate hit.
  Yaobow now matches these timer boundaries and rejects overlapping
  applications; contact and frame dispatch order are unchanged.
- **Task 22 (`moveAndSelfRot`):** `direct=0` lerps `start_pos -> target_pos`
  over `expt_time`; `direct=1` translates along the object's local +Z forward
  axis by `directDist * t`; non-zero `speed_X/Y/Z` rotates around local axes
  by `speed * dt` degrees per tick. The update at `0x00595d8d` compares
  the unrounded elapsed sum to the duration even though the displayed
  position uses the stored float. In target-position mode the blend
  fraction is stored as a float, but interpolation itself rounds only
  the final coordinate (`0x00661bf0`). For the original M17/1
  `cookie01_1`, the 1.25-second outbound Z is `4533.48681640625`;
  intermediate float rounding instead gave `4533.4873046875`.
  The final update clamps translation but
  still multiplies the angular speed by the full update delta at `0x00595ecc`.
  The spin guard tests for exact zero (`0x00595e8f`–`0x00595eca`); a retail
  routine probe confirmed it forwards even speeds below `0.0001` degrees
  per second. The rotation helper (`0x00661cd0`) rotates about the captured
  right, up, and forward axes; for an orthonormal starting orientation this
  is equivalent to appending local X, Y, then Z rotations. The Euler setter
  (`0x00665990`) reapplies the stored scale and translation. An isolated
  retail probe using the native matrix multiply and a substituted reciprocal
  square root confirmed this for a yawed frame scaled `(2, 3, 4)`, with both
  positive and negative mixed-axis spin. OpenPAL4 separates the positive
  basis lengths before composing the rotation and reapplies them afterward.
  In a scan of 271 shipped GOBs, the 37 records with explicit spin speeds
  were all in M17: 17 spin only about Z, and 20 have all speeds zero.
  The rollback constructor at `0x00595f58` negates all three angular speeds
  and builds a target-position move back to the captured outbound start
  (`0x00595fd8`–`0x00596002`). Isolated retail execution with `cookie01_1`'s
  authored 3-second move and 80-degree/second roll passed `+100`, `+160`,
  `-40`, and `-240` degrees to the rotation helper for outbound deltas
  `1.25`, `2.0` and return deltas `0.5`, `3.0`. Both finishing positions
  clamp, but the residual roll is only cleared by the following task-16
  reset. The original fixture checks those four poses, scale preservation,
  and the next outbound scan.
  The 20 moving M17 projectiles also author `H_168` with effect count `-1`.
  Task startup attaches and plays it (`0x00595cd3`–`0x00595d3b`), while a
  completion update stops the handle through `0x00639b60`, detaching it
  to fade at its last frame. A return leg inherits the effect rather than
  carrying the outgoing instance into rollback. OpenPAL4 uses the field
  EFT player's looping and drain paths for this authored family.
- **Launcher RNG:** `ReadProperties` samples `[launch_tMin, launch_tMax]`
  (defaults `0, 1`) via the shared CRT at `0x005a4c42`, even without a launch
  name. For the direct launch path (`0x005a4454`), a positive countdown can
  cross zero or hit it exactly. A missing target leaves it exhausted without
  another draw. On success the target is positioned, enabled, and started
  before resampling at `0x005a4537`. Loading and successful launches both
  use the `timeGetTime`-seeded range helper. Verified the load branch for
  empty/nonempty launch names and the direct launch expiry/lookup gates by
  executing the original routines with an injected clock. A direct launch
  also calls the projectile's virtual `ReadProperties` before repositioning,
  activation and touch (`0x005a44aa` onward). For an obstacle projectile,
  that contributes a property-read draw before its waits and the launcher's
  resample. The 20 `H_167` launchers in M17/1 and M17/3 take the other
  branch: on countdown expiry `0x005a4343` zeroes the timer and starts a
  one-shot effect attached to the launcher. Each subsequent scan checks
  the handle (`0x005a42ee`); only after it clears does `0x005a43aa` resolve
  and release the projectile, then resample. A missing projectile leaves
  the effect path ready to retry lookup without replaying the effect.
  OpenPAL4 uses the tagged field EFT lifetime for this gate, not a fixed
  guessed duration. A real zero-delta scan leaves a positive countdown
  unchanged but can release or retry an expired warning once its handle
  has retired. The obstacle update runs its inherited machine tasks first,
  then exits when the player controller is inactive or unbound
  (`0x005a3fdd`–`0x005a3ffa`), before contact or either launcher branch.
  Consequently `giPlayerLock` freezes both countdown and release without
  stopping motion tasks or rewinding an existing warning effect. The
  warning root is parented to the launcher frame (`0x005a4393` →
  `0x00639710` → `0x00628070`), so an active warning follows the moving
  launcher even while the release gate is closed.
  The stock regression runs two launchers and checks that one launch
  can proceed after its own effect retires even while the other plays.
  Native immediate registration precedes frame attachment; Yaobow
  uses its existing GOB frame placement from registration. The first
  rendered frame and original device timing are not compared here.
  Both launch branches remove the projectile, reread properties, set its
  position, reactivate and touch it, restore opaque white, and reinsert it
  (`0x005a43c7`–`0x005a4434`, `0x005a449d`–`0x005a450a`). Reinsertion
  checks the active/render flags (`0x0051c452`–`0x0051c464`). Yaobow
  restores both entity and GOB activation on relaunch and keeps obstacle
  mesh visibility under `selfvisible`. The stock M17/1 `cookie01_2`
  regression starts from a disabled projectile and checks that the
  movement task starts without showing its placeholder mesh.
- **Launcher EFT teardown:** Both executables' GOB collection loader
  (`0x00518f90` → `0x005a68f0`) clears the previous collection when it
  opens the new GOB. That clear calls each object's cleanup slot `+0x2c`
  before its deleting destructor (`0x005a69d9` → `0x005a62b8`).
  Deserialization instead constructs a new object via the type factory
  before calling `0x00599740`; its model-load slot `+0x40` also calls
  `+0x2c` on entry. For obstacles this is `0x005a3f90`, which smooth-stops
  a live launcher handle before base cleanup. The destructor's separate
  handle release (`0x006392d0` → `0x00639a00`) only clears the handle
  fields; it does not stop the instance. Neither ordinary visibility
  removal (`0x0051c4f0`) nor the property reread slot `+0x74` is this
  cleanup boundary. On map load the native field effect singleton is
  reinitialized at `0x00518d60`–`0x00518d67`, before GOB replacement at
  `0x00518f90`. Initialization calls `0x0062f210` → `0x0062f260` →
  `0x00630920` to release the initialized group's attached roots and
  detached tails. The subsequent GOB cleanup cannot smooth-stop a handle
  already cleared by this step. Yaobow likewise releases the scene-owned
  roots on replacement rather than carrying launcher tails to the new map.
- **Task 22 projectile EFT:** The M17/1 and M17/3
  cookie projectiles author 11 and 9 `H_168` movement effects respectively,
  all with `CSTR_GOMTask_moveAndSelfRot_effect_time = -1`. This is separate
  from the launcher-owned `H_167` gate and from stored GOB `H_168` hosts.
  The task Start callback (`0x00595b10`) smooth-stops its prior handle if
  live, passes the effect repeat field to the field group, and attaches
  the new handle at local `(0,1,1)` to the moving projectile frame
  (`0x00595cb8`–`0x00595d3b`). The running callback stops it on reaching
  the duration **before** publishing the final transform
  (`0x00595d8d`–`0x00595dde`). Task destruction also smooth-stops it
  (`0x00595a4c`–`0x00595a6b`); the activation slot `0x005a1990`
  clears the task lists through `0x005ec190`, unlike the independent
  launcher handle. Both builds have the same callbacks.
  Yaobow starts the task-owned effect with the authored repeat and object
  clip flag, and smooth-stops it on task completion, reactivation or
  projectile relaunch. The stock regression verifies that `H_168` follows
  the projectile, detaches at the pre-final-write frame, and does not
  stop the other launcher's `H_167` when the projectile is hidden.
  This does not verify native initial rendered-frame timing or reproduce
  the full GOM task scheduler.
- **Task 0 lava EFT:** M14/1's 13 and M14/3's 8 lava obstacles each
  have two `Move` tasks that author `H_187` with repeat `-1`.
  M14/1 `lava01` has two 2-second moves. Unlike task 22, Move Start
  registers at the owner's position
  (`0x00595280`–`0x005952bf`) and holds a translation-only binding via
  `0x00639790` → `0x006280d0`. The effect's task pass reads that
  frame's position at `0x00629c87`–`0x00629cb0`; it does not parent the
  entire effect frame or use the `(0,1,1)` offset. Move completion
  stops the task sound but leaves the EFT handle live
  (`0x0059532d`–`0x00595366`); its destructor smooth-stops it
  (`0x00595074`–`0x0059507f`). The task group destroys its list when
  settled (`0x005ec16a`–`0x005ec179`). Rollback constructs a new Move
  task with the original effect name and repeat (`0x00595437`–`0x00595471`).
  Two successive moves can therefore own two distinct roots at once,
  before either is retired by group cleanup. It would be incorrect to
  reuse task 22's single current-effect slot or its stop-at-motion-end
  behavior for these lava moves.
  The obstacle tick services the forward list at `0x0059f104` and
  switches to the rollback list at `0x0059f058` after the forward list
  settles. Yaobow appends independent roots under the current move
  group's tag, drains that group before rollback starts, and retains
  rollback roots until rollback settlement. The root pass samples the
  owner's position after EFT tasks and before the object pass, without
  inheriting owner rotation or scale. The stock `lava01` regression
  verifies two simultaneous roots in each direction and checks that
  all four starts use the authored repeat `-1`. This uses the existing
  obstacle motion scheduler; frame-for-frame task timing is not claimed.
  An audit of all 271 shipped GOB files found no other nonempty movement
  task effect names: 42 `H_187` Move references and 20 `H_168` task-22
  references, all on objects whose header type is 10 (obstacle).
- **Immediate startup boundary:** The native registration helper calls
  root Start (`0x0062ff1b` → `0x00629880`) before binding the owner. Start
  resets objects and arms the task list via `0x005ec080`; it does not
  execute the scripted tasks. Those start in the later tick
  (`0x00629c6d` → `0x005ec151`). In the owned CPK, `H_167` and `H_168`
  have no particle objects, and all three `H_187` emitters author
  zero pre-render time. No pre-attachment particle births or task
  callbacks were found in this stock slice; that does not verify
  device-level first-frame rendering.
- **Task 19 (`timeWait`):** Obstacle touch (`0x005a4700`) reaches the inherited
  machine path (`0x005a1400`), which rejects busy and exhausted objects before
  the task builder (`0x0059f2e0`). The builder samples each wait in authored
  order using the shared CRT, including fixed waits; defaults are `0, 1`.
  Waits complete only after elapsed time exceeds the sampled duration.
  Rollback uses that same duration (`0x00598640`); only a fresh group,
  including a repeat after settlement, samples again. Native execution
  verified busy/exhausted rejection and the strict expiry boundary. Yaobow
  still approximates full obstacle task-group frame scheduling.
  The 20 M17 single-task projectiles are the bounded exception: their only
  task is `22`, with mode 1 and zero wait. Activation puts it in Waiting
  (`0x005a1481` → `0x005ec080`); the first scan captures the pose and starts
  the trail without consuming motion time (`0x005ec132`–`0x005ec154`).
  Finishing travel drains the effect. A later scan recognizes the finished
  group (`0x005ec0f2`, `0x005ec175`), and the next machine update clears
  busy (`0x0059f065`). These are two separate scans even without a return group.
  The 51 M17 compound `16,22,6` obstacles (33 in block 1, 18 in block 3)
  use mode 1 with zero delays for all three tasks.
  Task 16 applies the pose on startup, preserving the current mesh scale
  on both the outbound and generated return reset (`0x005981c0`,
  `0x00598210`). It retires on a
  later scan, and Task 22 must then see a strictly later stored clock.
  The outbound completion scan consumes its entire motion delta, not
  passing any remainder to Task 6. Task 6 starts the return group through
  `0x00597190`; the machine scans it only after the primary group settles
  (`0x0059f039`–`0x0059f058`, `0x0059f0fe`). The return movement starts
  without advancing, then the return pose and cleanup tasks start and retire
  in order. The generated cleanup (`0x005982b5` → `0x005970a0`) uses the same
  primary rebuild as M14's obstacles: `0x005a1580` invokes the obstacle
  virtual `+0x44` (`0x0059f2e0`) and activates the rebuilt primary via
  `0x005ec080`. After recognizing the return group's disposal, the machine
  resumes the primary on the next scan without clearing busy. An isolated
  execution of the retail scheduler with controlled callbacks confirmed the primary scan sequence,
  including a positive delta that rounds away at the strict successor boundary.
  A separate probe confirmed that the machine scans the return group only
  after primary recognition, and selects the rearmed primary when present.
  The authored single and compound programs also scan on a zero-delta world
  update: startup and settlement can occur, but a successor cannot start
  until its stored clock advances. Agent pause skips the world update rather
  than submitting a zero-delta scan.
  Other obstacle task shapes still use the existing scheduler.
- **Proximity physics & damage (`0x005a3fd0`, `0x00426500`):** Horizontal range
  `<= trigger_distance` and vertical `|player.y - obj.y| < player_height`
  applies `suction` pull (stopping within `0.8 * combined_radius`), `thrust`
  push (`applyDirect` forward or radial outward). Only positive thrust sets
  the contact latch and dispatches `effType` 1 (instant), 2 (DoT ticking
  every `effDuration` for `effTime` with immediate initial tick), or 3
  (temporary slow). Suction without positive thrust still submits its pull,
  but neither dispatches the effect nor sets the latch
  (`0x005a4105`–`0x005a4133`).
  The contact callback at `0x005a412e` dispatches instant damage, starts
  DoT, or starts slowdown synchronously (`0x005a4550`–`0x005a45ad`),
  after suction has been submitted and before thrust is submitted. Later
  GOBs observe the new status in the same pass. The periodic DoT scan is
  separate and runs after GOB dispatch. Suction and thrust retain the
  time-scaled strength in the FPU until storing each binary32 component
  (`0x005a40c1`–`0x005a40e8`, `0x005a41c5`–`0x005a41f4`).
  Decaying thrust similarly uses the unrounded subtraction for that
  scan's submission while storing the strength for the next scan
  (`0x005a4232`–`0x005a427c`).
  An isolated retail probe confirmed that the exact horizontal boundary is
  inside, while the exact vertical boundary is outside above and below the
  obstacle (`0x005a4044`–`0x005a407c`). The height getter is the same one
  used for physical GOB selection (`0x00443790`): twice the leader's
  load-time clump sphere radius. OpenPAL4 caches this as a diameter, so the
  world obstacle scan uses it directly, not twice the diameter.
  The GOB loader copies `trigger_distance` verbatim (`0x00599856`); the
  horizontal comparison does not substitute a default radius. Zero admits
  only coincident XZ, negative or NaN admits nothing, and positive infinity
  leaves the horizontal range unbounded.
  Suction and radial thrust use a separate threshold: the binary32 `0.8`
  constant times the sum of the player and obstacle cached model radii
  (`0x005a4082`–`0x005a40a4`). The obstacle radius comes from the merged
  clump-local atomic spheres (`0x00666cf0`/`0x00666f10`); the GOB scale
  initialization copies it from `+0xdc` to `+0xec` without multiplying by
  the authored render scale (`0x0059972a`, `0x00665e72`). OpenPAL4 measures
  this in the existing model parse, independently of `trigger_distance`.
  Strictly outside the threshold the native helper divides the horizontal
  vector by its length plus binary32 epsilon (`0x00667430`), even if
  suction is disabled. At or inside the threshold it submits no suction
  and latches the negated raw displacement for radial thrust
  (`0x005a418b`), including a zero vector at the center.
  Damage removes `max(1, (int)(max_hp * 0.01 * effHurt))` and clamps leader HP
  to `>= 1` (obstacles never kill the leader).
  The retail routine multiplies by the binary32 `0.01` constant in a wider
  accumulator, then truncates (`0x00426576`–`0x00426592`). Thus 10% of
  200 max HP removes 19 HP, and an admitted zero-percent hit still removes
  one HP.
  Retail also creates a `RoleHpDec` bitmap
  number for each admitted damage tick. It skips both HP mutation and the
  label if the role's HP is already at or below 1. The `"%d"` label formats
  the negated computed damage, not the actual HP lost after the clamp
  (`0x00426561`–`0x004265b8`, `0x004266a6`–`0x004266d2`). Its screen
  anchor is captured at impact by projecting the actor's position with
  its cached clump Y bound (`+0xf4`) and 20 world units added
  (`0x004265b8`–`0x004266e3`).
  The widget is owned by the hit actor (`0x00426722`–`0x00426732`).
  An isolated execution of the label updater (`0x004270a0`) and finish
  predicate (`0x004c23c0`) confirmed 80 UI units/second upward and
  retirement at 0.5 seconds, with full opacity before expiry. The draw
  path (`0x004c2158`–`0x004c22bf`) uses the 5/sec pulse as glyph scale
  on both axes, not as horizontal movement. At 1/16-second steps,
  scale and Y offset are `(1.625, -10)` at 0.125 seconds and `(1, -20)`
  at 0.25 seconds. OpenPAL4 draws the same atlas with a fixed screen
  anchor and advances the pulse in simulation, not in the UI draw.
  The M17/1 obstacle fixture records the shipped atlas's `-19` glyph quads
  for a hit that removes only 9 HP, then verifies no draw at expiry.
  An active damage-over-time effect rejects a new one without refreshing its
  clocks or applying another initial hit (`0x004262c0`). The update checks
  expiry first, including exact equality, then submits at most one periodic
  hit and clears the interval clock without carrying any excess delta
  (`0x004263e0`–`0x00426450`). A zero interval ticks on each update before
  expiry, including real zero-delta scans. A positive interval can also
  tick on a zero-delta scan if the prior scan rounded its stored clock up
  to the threshold without reaching it in the wider comparison.
  Type 3 dispatches a slow for `effTime` (`0x005a4570`). An active slow
  rejects another without refreshing it (`0x00426340`). The controller
  stores elapsed time as a float, compares the wider sum, and restores
  its previously selected mode on equality or overshoot (`0x00426451`–
  `0x00426487`); a zero-duration slow expires on the next controller scan,
  even at zero delta. Mode zero selects `C02` and ground speed
  `169.9 * 0.4` (`0x00427dd0`, `0x00427ae6`, `0x00427bd5`), rather than
  locking movement. OpenPAL4 applies that speed to voluntary ground
  movement only, retaining the existing steering and acceleration. Its
  status clock advances in the active controller before its later movement
  gates. `giPlayerLock` clears the active flag (`0x004236bb`), so both
  obstacle contact (`0x005a3fe7`) and the status clock (`0x00424369`) pause
  without clearing the status. Task 11 also clears this flag through
  `0x004236b0` (`0x00593314`) and restores it on queue completion. The
  camera input lease now pauses obstacle contact, launch countdowns and
  status scans without setting the durable script lock. Existing obstacle
  machine motion and attached warnings still update before the gate.
  The retail field update dispatches GOBs at `0x00519930`, then the party
  update at `0x00519941` reaches the controller status scan (`0x00424423`).
  `giNewGame` (`0x005d2180`) tears down the old controller at `0x00423570`
  and clears both the DoT and slowdown flags through `0x004263b0`.
  OpenPAL4 clears them at the new-game callback, not just on block load.
  The GOB reader stores binary32 `effTime`, `effDuration`, and `effHurt`
  unchanged (`0x005a4a55`–`0x005a4ae2`), defaulting only absent values to
  zero. An unordered clock comparison neither expires nor fires that clock.
  Damage uses the signed low 32 bits of the truncated x87 integer result
  (`0x0067441c`), then enforces the one-HP minimum; invalid conversion
  supplies zero low bits. The shipped obstacle records use finite,
  nonnegative values for all three properties.
  No type-3 entries were found in the 237 shipped obstacles; isolated
  retail probes and synthetic movement fixtures cover the path.
  Direct thrust captures the frame's complete forward basis, including its
  Y component and scale, multiplied by horizontal distance at first contact
  (`0x005a414a`–`0x005a4189`). The latched vector is used even if distance or
  orientation changes before release; it is not a normalized horizontal
  direction. A retail probe verified the resulting three-component submission.
  Out of range, `0x005a4232`–`0x005a4253` subtracts a fixed `0.75`
  from the latched thrust per scan, then scales any positive remainder by
  delta for submission. It does not multiply the stored thrust by `0.75`
  or discard positive tails below `0.05`. Re-entering before exhaustion
  resumes the reduced thrust in its latched direction without retriggering
  the contact effect (`0x005a4126`). A retail routine probe confirmed this
  sequence at varying frame deltas.
  An enabled obstacle receives a real zero-delta world scan
  (`0x005a6498`–`0x005a64a8`). Its proximity update still latches first
  contact, dispatches effects, and decays latched thrust out of range; force
  callbacks receive zero displacement. This does not apply when the world
  scan is skipped.

#### Combat EFT Embedded Effects (Partial Implementation)

The owned `Effect/script` assets embed a complete child `Effect` inside each
`EffectObject`; `pick.eft` contains three child strips under `pick_1`.
The decoder now preserves these trees and the combat renderer recursively
instantiates them. Live target-pick checks show the ground ring moving with
the selected enemy. This does **not** establish original-game visual parity.

Clean-room disassembly of the owned `pal4_dump.exe` establishes:

- The EFT wrapper transform reader (`0x0060f6b3..0x0060f84d`) accepts
  integer and float properties and reads only lowercase axis suffixes.
  Native emulation with only property lookup substituted confirmed mixed
  numbers, zero position and rotation defaults, and unit scale.
- `PlayEffectTask::Start` (`0x0061f010`) queries the object's playback
  interface and invokes slot `+4`. `EffectObject::Play` (`0x0060fc90`)
  rejects an already-active object before changing its loop flag.
- `PauseEffectTask::Start` (`0x0061ebe0`) invokes slot `+8`.
  `EffectObject::Pause` (`0x0060fd60`) returns when the child runtime at
  `child+8` is non-null; otherwise it calls `0x006298f0`, which itself
  requires that runtime to be non-null. Consequently this path does not
  pause an embedded effect. Do not infer pause behavior from the task name.
- `RewindEffectTask::Start` (`0x00620370`) invokes slot `+0xc`.
  `EffectObject`'s implementation (`0x0060fd80`) calls `0x00629c40`,
  clearing the paused flag rather than resetting the playback clock.
- `StopEffectTask::Start` (`0x00623de0`) immediately calls slot `+0x10`
  when `Smooth` is false. When true, it obtains a delay from slot `+0x14`;
  update (`0x00623e30`) accumulates elapsed time and stops at or beyond that
  delay. Its completion getter (`0x00623dd0`) uses that stop-complete flag,
  rather than the ordinary task's authored expected duration. The update
  stores and compares the same single-precision elapsed time after
  RenderWare sets x87 precision to 24 bits. Both native builds call
  Stop on the tick where the sum rounds up to the 0.8-second delay,
  even though the same sum in the CRT's 53-bit mode would not yet
  trigger Stop. The combat regression covers the adjacent hold and
  completion cases.
  The hard variant still uses the ordinary authored expectation for
  completion (`0x623ddb`). The completion callback (`0x623e70`) calls
  the same hard-stop slot again and clears its interface pointer.
  Executing both callbacks against the native wrapper (`0x60fda0`)
  stopped a child at Start and again after it was reactivated.
  Thus a Play between Start and completion can run temporarily, but a
  Play after completion is not affected by that StopEffectTask.

The smooth-stop delay getter (`0x0060fdd0`) is not a passive duration query:
it calls the object's main vtable slots `+0x30` / `+0x34`
(`0x0060f650` / `0x0060f690`). The first recursively invokes `0x00629b60`.
That routine destroys task playback through `0x005ec190`, clears task
bindings, starts every loaded object's drain callback and returns their
maximum tail duration. An already-draining child has no task playback left;
a repeated query returns zero, not a fresh drain interval.
The recursive walk calls the initialized wrapper's drain callback even
if that wrapper has not played. Emulating the walk with a dormant
grandchild returned its 0.8-second billboard tail when prepared and
zero when its task runtime was absent. Its tail extends the outer stop
delay without making it visible.

The base duration getter `0x00605df0` returns **0.8 seconds** from
`0x0084362c`. Standard billboard/strip/cylinder/sequence/thunder drain
callbacks capture alpha divided by this duration; their update callbacks
subtract that rate times delta, with integer alpha conversion and zero
clamping (billboard: `0x00604a00`, `0x00605080`). Camera and sound drain
callbacks stop their active operation immediately. Particle objects instead
return `PrtLife + PrtLife_Bias` (`0x006108e0`); the reader at
`0x00611ef0..0x00611f32` maps `Attr_Prt_PrtLife_Bias` to `+0x118` and
`Attr_Prt_PrtLife` to `+0x114`. Dynamic strips return their lifetime
(`0x0060d490`). Their drain flags suppress new emissions/samples without
deleting existing tails.

The combat player now cancels nested task evaluation on smooth stop, freezes
task-driven transforms, fades quad-based geometry and retains existing
particle/trail tails without new emissions. A parent's estimated duration
does not truncate a draining descendant, but actual completion of its
local task group does: the group poll (`0x00629c50`) checks only its own
task-runtime completion byte before tearing down the group. Running
the native poll confirmed an already completed local task triggers
teardown, whereas an empty task list does not. A three-level regression
covers ancestor completion while the grandchild is still draining.
`RewindEffectTask` is decoded and does not restart or resurrect an
embedded child.

Smooth stop sets the wrapper's `+0xb` latch (`0x0060f650`). Its update
(`0x0060fab0`) skips child task polling while the latch is set; separate
object updates still let the drain tails run. Immediate stop
(`0x0060fda0`) and Play (`0x0060fc90`) toggle the active flags without
clearing the latch. A native wrapper probe with child callbacks
substituted confirmed that replay rearms the child but does not poll it
until the latch is cleared. The parent playback reset (`0x0060f930`)
clears it. Yaobow preserves the latch across explicit stop/replay and
clears it on parent restart. None of the 499 extracted scripts lists a
Play after a smooth Stop on the same binding in the same task list.

`Attr_Task_PlayEffect_Loop` and `Attr_Task_StopEffect_Smooth` enable their
path only when native integer conversion yields a positive value
(`0x0061ef80` and `0x00623d70`). Both original readers and the actual
integer converter agreed across missing, negative, zero, positive and
fractional values in emulation, with only property lookup substituted.
The decoder now follows that rule. All 1,426 Play flags and 580 Stop flags
in the extracted scripts are integer zero or one.

`TrackTask` reads its own duration independently of the task clock.
The original reader defaults to 5 seconds and track type 2, preserves
zero and negative authored durations, and uses positive integer
conversion for Loop, Result and Autoface. The relevant reader paths
(`0x0062475c`, `0x0062484c`, `0x00624a29`) were exercised in emulation,
substituting property lookup where applicable. The 32 shipped tracks
in eight EFTs explicitly set durations (0.2–20 seconds) and types
(30 type 2, two type 1). Rust now matches the reader; the native sampled
spline, autoface, and runtime handling of short or nonpositive
durations remain separate from decoding.

Targeted emulation of the control-point reader (`0x00624662..0x006246f7`)
substituted only property lookup on a supplied point child. The three
coordinates accept signed integers and floats, default independently
to zero, and use exact lowercase suffixes. The typed decoder now
feeds those values to the existing spline and playback code.

Track sampling defaults on and requires a positive integer
`Attr_Task_Track_Sample`; `Attr_Task_Track_Min_Time` defaults to zero.
Native Start (`0x00624a90`) transforms the task's point array by the
owner's modeling matrix and sets speed to the sum of adjacent segment
lengths divided by the Track duration when minimum time is nonpositive.
Update (`0x00624ce0`) advances at most one segment per tick, using a
strict per-axis 0.01 threshold on the remaining point distance and
normalized direction. It drops overshoot at internal vertices, preserves
the final overshoot for a nonlooping track, or snaps to point zero for a
loop (no closing segment). With point transform, normalization and
object callbacks substituted, the original 0→10→30 unit path produced
those transitions for both loop flags. The task group (`0x005ec0b0`)
does not Update on the Start tick, and calls Update before checking
the authored expectation (`0x005ebef0`) and invoking Stop.
The Track loop flag only loops the path; it does not prevent the
containing group from completing on a finite expectation. Combat polls
finite roots even when they contain a looping Track or have a zero
nominal duration. A repeating root prepares again only on group
completion; indefinite and empty groups do not wrap an estimate.
`TrackTask::Stop` (`0x006250e0`) clears the task's active byte and
does not write a new position. The fallback path sampler likewise
publishes the final update but must not keep moving the receiver while
other tasks keep its group alive.

Start divides by the signed Track duration at `0x00624b6e`. With duration
`-3` and an initial ten-unit X segment followed by a twenty-unit Y
segment, both originals published X positions `0`, `-5`, and `-12.5`
on Start and subsequent `0.5` and `0.75` second updates. Native stepping
now accepts finite negative durations; zero duration still does not
enter the point stepper, avoiding nonfinite draw coordinates.

The raw-point reader (`0x0062495b..0x006249c7`) copies authored points
when sampling is off. Type 2 appends the first point even if Loop is
off; other types do not. Execution in both originals with vector
insertion substituted confirmed the point lists for types 1–3.
Supported receivers use the native point stepper for these tracks,
including the type-2 closing segment in the distance calculation.
Only the two type-1 DynamicStrip bindings below use raw points in
the scanned stock corpus.

The DynamicStrip Track adapter (`0x0060e7f0`) replaces the emitter
translation and rebuilds its modeling frame (`0x00649450`). Combat uses
native stepping in effect-local coordinates for unsampled type-1
DynamicStrip tracks. Autoface calls the receiver with the next path
point, but DynamicStrip's facing slot (`0x004b1e50`) is a no-op.
Executing that slot through Track Start and Update in both originals
produced the same translation sequence with and without Autoface.
The stock bindings do not enable Autoface. The asset regression exercises
both nested strip bindings in `H_B12_X01_2.1`, including restart.
Both binaries' Track interface tables also bind Billboard, Clump,
Cylinder, the embedded Effect wrapper, Particle, SequenceAnim, Sound3D,
Strip, and Thunder to `0x004b1e50`. All ten slots were executed without
state writes. Sampled tracks on these receivers keep native stepping
when Autoface is set. Camera's separate facing routine (`0x00607420`)
is not covered by this rule.
Its translation slot (`0x00607600`) accepts a Track position only when
loaded and active, for both private and inherited cameras. Direct
execution in both originals confirmed that rejection preserves the
previous translation. The Track clock still advances; a camera that
starts mid-track receives the current position, not a restarted path.
Sampled Camera Autoface passes the next modeled point directly as a
direction, without subtracting the eye. After translation, the facing
adapter builds a normalized basis around world Y and publishes absolute
Euler angles through Rotate (`0x006079c0`), saving and clearing an
existing look-at lock. Inherited cameras still accept translation but
reject rotation. Both original builds executed these callbacks and
produced the same angles for the non-axis-aligned fixture. On finite
completion, native Update can read beyond the last point when Autoface
is set; Yaobow retains the last valid heading instead of reading beyond
the path. No stock binding in the scanned corpus enables Autoface.

The facing basis normalizes forward, right and up using the runtime
RenderWare lookup at `0x00607479`, `0x006074cc` and `0x0060751f`. In
both builds, the oblique direction with bits
`[0x400a0cc1, 0x411f2f99, 0xc0d0a8e9]` publishes Euler bits
`[0x42f93ba2, 0x419273b6, 0x43340000]` with game-time precision;
wider CRT mode instead gives pitch `0x42f93ea4` and yaw `0x419274ab`.

Positive minimum time selects an acceleration at Start
(`0x00624b78..0x00624be0`). Initial speed is the same rounded
length-over-duration value; Result changes which acceleration is solved
for, not whether the receiver's authored translation is added to the
path. Update subtracts the old distance from the new one using
`(initial_speed + acceleration * elapsed / 2) * elapsed`
(`0x00624d11..0x00624d6a`). Both original builds matched the runtime
regression's sampled positions for both Result values, including an
internal snap. All 32 local shipped Track definitions use nonpositive
minimum time and no Result, so the accelerated cases are synthetic.

The Effect creates its modeling frame at `+0xac` (`0x006294e0`),
rebuilds it from its own placement (`0x00629cc0`), and parents the
receiver frame underneath it (`0x00628e78`, `0x006296fe`). An
EffectObject instead puts its authored placement on a separate wrapper
frame (`0x00610200`) and parents the child Effect's initially identity
frame underneath (`0x0060fcea`). Track Start samples only the Effect's
own modeling matrix, not the wrapper or an attachment parent. On an
unattached root, a point transformed at Start is still written as the
receiver's local translation and composed with the live parent again.
Combat stores the modeled points per playback so changes to root
placement after Start affect frame composition but not path speed or
the stored points. A socket-parented root still samples its own bind
offset and rotation at Start; it excludes the socket's world transform.
Both original builds transformed the path `[0, 0, 0]` to `[0, 10, 0]`
into `[0, 1, 1]` to `[0, 1, 11]` with the native socket-local offset
and X rotation. The native point transform read the modeling matrix
even with a distinct socket-composed world matrix present.

Track Start (`0x00624a90`) transforms the point list in place through
RenderWare's array dispatcher (`0x00694640`). Both Windows array backends
(`0x006acc60`, `0x006ace70`) pair the X product with translation, like
the single-point backends. In both original builds, points
`(16777216,1,1)` and `(16777216,3,4)` become `(2,1,1)` and `(7,3,4)`
with first matrix row `(1,1,1,-16777216)` and unchanged Y/Z rows.
Combat captures these rounded points before publishing the initial
receiver position or calculating segment lengths.

Running the native wrapper frame builder with RenderWare calls
substituted confirmed XYZ scale, X/Y/Z rotation, then translation.
Fallback billboard and afterimage positions now use the same composed
frame as 3D meshes and distance clipping, rather than reconstructing
child placement from accumulated yaw and component-wise scale. The
overlay remains a projected approximation, not a native quad renderer.

A native Start/Update probe executed the DynamicStrip setter, emitter
rebuild and frame-link routine with RenderWare matrix operations,
interface lookup and normalization substituted. A path starting at
`[1, 2, 3]` under scale `[2, 3, 1]` and translation `[7, 11, 13]`
gave reconstructed strip centers `[25, 62, 29] -> [45, 62, 29]`
for a placed root and `[9, 17, 16] -> [16.5, 17, 16]` for a child
under the same parent after a 0.375-second tick. The combat regression
checks both paths through actual strip samples. None of the seven
stock boss auras (`EFF20`–`EFF24`, `H_B20`, `H_B21`) handled by the
combat socket path contains a TrackTask. No socket behavior changed.

Track Start and Update use RenderWare normalization (`0x00694260`) for
the segment and remaining directions. Its reciprocal square root
rounds into a 4096-entry table initialized at `0x00694710`, rather than
using an exact unit-vector division. All inverse table entries matched
the synthesis already used by the particle runtime. For Track, the table
index uses the staged X/Y/Z sum of squares. In both original builds,
direction bits `[0x400a0cc1, 0x411f2f99, 0xc0d0a8e9]` give squared
length `0x43122800` after startup, selecting the next reciprocal-table
entry compared with the wider result `0x431227ff`. An emulated
non-axis-aligned three-point path executed the original transform and
normalization with allocation, interface lookup and the position
receiver substituted. The regression matches all five movement
publications bit for bit, including the intermediate snap and final
overshoot. With RenderWare's runtime precision initialized, both
originals round each segment's squared components in Z/Y/X addition
order before the square root and path-length sum (`0x00624b2a..0x00624b74`).
The regression's startup speed is `0x40c07215` rather than the wide-mode
`0x40c07216`. Update rounds the elapsed sum, the distance difference and
the displacement before adding it to the saved position. With initial
X `-1`, speed bits `0x3f7ffffe`, unit X direction and delta `0x3f800001`,
both builds publish zero instead of the wide-mode residual `0xa8800000`.
For the same three-point startup fixture with minimum time 0.9, the
two Result branches give acceleration bits `0x41f97773` and `0x4122273d`.
Additional task modes and live placement remain unverified.

All 30 shipped sampled tracks use type 2, which builds a periodic cubic
B-spline (`0x007d6c20` → `0x007d61d0`) even when the playback loop flag
is off. It filters authored points over at most ten cyclic neighbors,
then evaluates four adjacent controls using linearly interpolated
entries from the 256-interval cubic basis tables (`0x007d6e60`,
`0x007d6850`). The Track reader produces `point_count * (Sample_Coeff + 1)`
samples at equally spaced parameters, including the repeated first
sample at the end; `Sample_Coeff` defaults to 4. The original initializer,
constructor and sampler were executed with only allocation/free
substituted. Asset tests compare the 36-, 25- and 60-sample paths for
`H_190`, `H_094` and `CA47`, which cover even, odd and truncated control
filters. Combat steps along the sampled points using the same
constant-speed state as unsampled tracks; nonconstant modes retain their
previous behavior.

Sampled type 1 is open regardless of the playback loop flag. Its filter
uses the first or last window of at most ten authored points at the
boundaries and a moving window in the interior (`0x007d6646`). After
applying the open coefficient table (`0x007d7130`), the filter reflects
the second control before the first and the penultimate control past
the last. The evaluator traverses
one fewer span than the periodic path and reaches the last authored
point instead of returning to the first. Both original executables
produced matching synthetic samples at four, five and twelve authored
points. No sampled type-1 binding was found in the shipped corpus.

Combat EFT looping sounds now belong to their `Sound3DObject`.
The reader (`0x0061f410`) enables looping only for a positive integer;
the task (`0x0061f470`) passes a play count of zero for loop or one
otherwise. The sound adapter (`0x00616d80`) rejects a second start
while active; smooth stop dispatches the stop adapter immediately
(`0x006164b0` → `0x00616eb0`), without waiting for the base object
tail. Native dispatch and a single stop were verified with the audio
calls substituted. Among the 499 extracted scripts, 9 of 686 authored
PlaySound3D tasks request looping, including `H_094`. Yaobow retains a
separate voice for each sound object until drain or effect teardown.
An additional probe of `0x00616d80`, `0x00616a00` and `0x00616eb0`
confirmed one-shots remain latched even after the audio handle expires.
Failed starts leave the latch clear, and stop clears it whether or not
the source is still playing. Combat one-shots therefore no longer go
through the shared UI sound ring, which could evict them independently
of their owner.

Both original builds prepend `gamedata\PALSound\` and append the
unmodified `Attr_Sound3D_SoundFile` value (`0x0061663b..0x006166b4`).
Play passes that filename to the audio backend, which opens it unchanged
(`0x00616de2..0x00616e08`, `0x00659620..0x00659643`). Combat now opens that
authored path, translating only path separators for the VFS; it no longer
trims whitespace or supplies a `.wav` suffix. The 622 sound objects in
the local 499-effect corpus all author `.wav` filenames. `H_B19_X05` names
`type.wav`, which is absent from the local sound directory; a failed sound
open does not reject the EFT root.

Despite its name, `Attr_Sound3D_2D` selects positional playback when
its native integer conversion is positive (`0x00616761..0x00616771`).
The native Play wrapper (`0x00616d80`) passes the current world-frame
translation and distances 300/600 to the spatial backend
(`0x00658330`). Zero selects the nonspatial backend (`0x00658160`).
An emulated start/update for both flags, with the frame accessor and
audio calls substituted, confirmed that the spatial branch snapshots
the source position at Play. The flat branch attempts an update, but
`0x00659570` rejects nonspatial voices. Combat uses the composed
effect frame and Radiance's scene listener for the positional branch,
and a listener-relative origin for flat audio. All 622 shipped sound
objects in the 499 extracted scripts use zero. This does not establish
that Radiance and the original audio backend attenuate identically.

The Sound3D EFT position reader (`0x0061657e..0x0061663b`) accepts
integer and float coordinates, defaults to zero, and uses lowercase
`SoundPos_x/y/z`. Native emulation confirmed the conversions with the
X/Y iterator lookups and Z property lookup substituted.

An owned-asset scan found **301 smooth-stop tasks**, all targeting embedded
`EffectObject`s, and no authored rewind tasks among the 499 EFT files.
Regression tests cover cancellation of pending messages, retained/fading
sprites, particle lifetime bias, parent-tail retention, immediate/repeated
stop interruption and replay opacity. Combat unit/E2E checks, the complete
EFT decode corpus and the game build pass. This milestone has no new
original-game visual comparison.

Remaining gaps include precise natural completion and loop boundaries
(instance duration is still estimated/clamped), native combat ownership,
rollback cycles and inherited task parameters (see below),
particle lifetime randomization and rendering limits, clump-material opacity,
full nested rotation/particle transforms, and original-game spell/stunt
comparisons. The lifecycle and embedded-effect parity items remain open.

#### Combat EFT Runtime Task Clocks (Partial Implementation)

Clean-room tracing of `pal4_dump.exe` corrects the former assumption that
mode-1 EFT tasks depend on the last task for the same object. The loader
`0x00628ec0` appends every generated task to the single group at effect
`+8` (`0x00629037`, `0x0062926e`). Append `0x005ec010` links the immediately
previous list entry through task `+0x30`, independently of the object index.
An earlier overlapping task on the same object is not that predecessor.

Readiness `0x005ebea0` and group update `0x005ec0b0` establish:

- Mode 1 with a predecessor requires its completed state 4 and
  `(waiting_clock - predecessor_finished_at) > authored_wait`; equality
  is not ready. With no predecessor it uses `clock >= wait`.
- Mode 2 starts at `clock >= wait`, independently of earlier tasks.
  Mode 3 starts immediately, ignoring the authored wait.
- Waiting tasks advance their clocks and may call Start. They do not also
  receive a running Update that tick. Even a zero-expectation task needs
  a later running update before its ordinary completion test can succeed.
- Running tasks advance their own elapsed time, call Update, test completion,
  record the actual group-clock finish time and call Stop. Group cleanup is
  recognized on a later scan, not at the last task's startup.
- Ordinary completion `0x005ebef0` rejects negative expected durations.
  Smooth-stop completion `0x00623dd0` instead uses its stop-complete flag:
  the drain starts in Start, but the task's delay clock begins advancing
  only in subsequent running updates.

The combat player now keeps per-task running/finish clocks rather than
evaluating the nominal decoder schedule every frame. Mode-1 messages and
other tasks follow actual predecessor completion, including smooth stops;
independent mode-2 tasks remain independent. One-shot visibility, camera,
sound and playback commands run on Start, not repeatedly after completion.
Wobble's running callback is separate from startup. Finite pending tasks
prevent the old estimated instance cutoff from truncating their schedule.
The decoder's schedule helper remains only a nominal estimate and now also
uses the list predecessor rather than per-object maximum ends.

The native transform/color predicates `0x00622650`, `0x00625db0`,
`0x006209e0`, `0x0061c330` reject completion while their rollback flags are
set. Their readers also load per-leg time bias and two interval properties;
scale update `0x00622750` repeatedly reverses direction and holds between
legs. The runtime clocks now preserve the non-completing predicate, but the
existing rendered rollback interpolation is still approximate. Exact
randomized legs, intervals, inherited parameters (`0x0063f170`), capture of
current pose/color at startup and class-specific Stop snaps require further
work; they are tracked separately rather than claimed as solved here.

An owned-asset audit finds **219 root effects** containing negative
expectations or rollback tasks without a root `ENDACT`, including `CA1`.
Native task non-completion alone must not become an indefinite combat lock:
combat/scene owners can stop these instances independently. Until those
ownership contracts and nested message handling are verified, instances
containing such tasks deliberately retain the pre-existing estimated host
timeout/loop policy. Their task clocks still do not falsely complete or
release dependent tasks before that timeout. This fallback is not native
retirement parity.

Focused regressions cover cross-object predecessors, overlapping absolute
tasks, strict/equal boundaries, immediate mode 3, startup versus running,
zero/negative expectations, actual smooth-stop completion, rollback
non-completion and preservation of the host timeout. Prior pose/render tests
explicitly perform a startup tick before measuring elapsed movement.
Natural group retirement, loop restarts, ownership, rollback rendering and
original-game visual comparisons remain open.

#### Combat EFT Scale Task Phases (Partial Implementation)

Further clean-room tracing of `pal4_dump.exe` establishes the Scale task's
state machine independently of the still-approximate Position, Rotate and
ChangeColor implementations:

- Reader `0x00622470` maps `Attr_Task_Scale_Time_Bias` to `+0x74`,
  `Attr_Time_Interval` to `+0x7c`, and `Attr_Time_Interval2` to `+0x88`.
  The inheritance flag is `Attr_Inherit_Pre_Task`, not transform inheritance.
  Targeted emulation substituting property lookup confirmed the scale
  coordinates and timing fields accept signed integers and floats with
  zero defaults and that axis suffixes are lowercase. Rollback and Result
  require positive converted integers: `-1` and `0.75` are off, `1.75`
  is on. The ScaleTask decoder now follows these reads; the shared
  predecessor-timing decoder and runtime phase calculations are unchanged.
- Start `0x00622660` captures the object's **current** scale in `+0x90..+0x98`.
  Target mode computes `(destination - captured) / leg_duration`; velocity
  mode uses the authored vector directly. Start itself does not move it.
- Running Update `0x00622750` adds velocity times this tick's delta to the
  object's current scale, allowing overlapping tasks to compose in list
  order. Target mode clamps the movement delta to the remaining leg time.
  Non-rollback velocity mode uses the full final tick, even when it
  overshoots the ordinary task expectation. Negative expectations continue
  moving until the owner stops the effect.
- Rollback uses **one expectation per leg**, not a triangle compressed into
  one expectation. At the outbound boundary it reverses velocity, snaps
  target-mode scale to the destination and starts the first hold. At the
  return boundary it restores the startup capture in both modes, selects
  the next outbound duration/velocity and starts the second hold.
- Hold clocks are tested **before** adding the frame delta. A frame crossing
  the hold threshold remains wholly held; the following update resumes
  motion with its full delta. Leg overshoot is discarded rather than carried
  into a hold or another leg. At most one leg ends per running update.
- Stop `0x006229f0` snaps target-mode scale to its authored destination;
  velocity-mode Stop does not snap. Completed tasks no longer recompute an
  old contribution over later tasks, and their resulting scale persists.

Rollback duration is `Expect_Time + uniform(-Time_Bias, Time_Bias)`. Start
and each completed return leg consume one original CRT `rand` draw; the
return leg reuses the outbound duration. `0x006751e8` updates global state
at `0x008c4190` by `state * 0x343fd + 0x269ec3` and returns
`(state >> 16) & 0x7fff`; Scale divides the draw by 32767.

The combat player now implements these scale phases and decodes all three
timing properties. An owned-asset audit finds **3,413 Scale tasks** across
the 499 EFT trees, **108** with rollback, one nonzero time bias, one nonzero
first interval, and no nonzero second interval or Scale inheritance flag.
The synthetic regressions additionally exercise both holds, randomized
cycles, large-delta boundaries, zero-duration target completion, negative
velocity expectations and sequential startup captures.

This is not full original effect parity. The player currently owns an
isolated CRT timing stream seeded at 1 and shares it between its active
root/nested effects; original process-global seeding and interleaving with
other consumers are not reproduced. Zero-duration target legs use zero
velocity until the boundary/Stop snap rather than propagating division-by-zero
values. Inherited scheduling parameters, other transform/color task phases,
native owner/loop cleanup and original-game visual acceptance remain open.

Validation for this slice passes 121 combat unit tests, five combat E2E
tests, eight EFT decoder/corpus tests (all 499 original EFTs), and the game
build. An isolated macOS live smoke test reached command selection after
the intro, executed an attack against monster 2500 (HP 70 to 53), and
returned to command selection without an action lock. This verifies local
integration, not visual or behavioral equivalence to a running original.

#### Combat EFT Rotation Task Phases (Partial Implementation)

Clean-room tracing of `pal4_dump.exe` extends the captured, incremental
task state from Scale to Rotate, but does not establish parity for the
object-specific rotation adapters or their rendered geometry.

Reader `0x00620710` maps `Attr_Add_Vel` to `+0x49` and its XYZ vector
(`Attr_Add_Vel_x/y/z`) to `+0x5c..+0x64`. The primary authored rotation is
at `+0x50..+0x58`. Rollback, time bias and the two holds are stored at
`+0x84`, `+0x90`, `+0x98` and `+0xa4`, respectively.

Targeted emulation substituting property lookup confirmed the RotateTask
reader accepts signed integers and floats for both vectors and timing
fields, with zero defaults and exact lowercase axis suffixes.
Result, Add_Vel, Rollback and LockedLookAt test positivity after integer
conversion; the end-velocity vector is read even if Add_Vel is off.
The typed decoder matches these reads without changing runtime adapters
or shared predecessor timing.

Start `0x00620a00` captures the current rotation at `+0xac..+0xb4`.
Target mode computes `(primary_rotation - captured_rotation) / duration`;
velocity mode starts with the primary vector as angular velocity.
When velocity mode has `Attr_Add_Vel` enabled, acceleration is
`(end_velocity - initial_velocity) / duration`
(`0x00620add..0x00620b0d`).

Update `0x00620b50` uses the following rules:

- It adds `acceleration * step` to velocity **before** applying
  `velocity * step` to rotation. This is frame-dependent velocity-first
  integration, not an analytical quadratic interpolation.
- Ordinary velocity tasks use the full final frame delta, including
  overshoot of their expectation. Target and rollback tasks clamp their
  movement step to the remaining leg duration.
- Rollback repeatedly runs full-duration outbound and return legs with
  the same prechecked hold clocks and discarded overshoot as Scale.
  At the outbound boundary it negates velocity **without negating
  acceleration**, and target mode snaps to the primary rotation.
- At the return boundary it restores the startup capture, chooses the
  next duration and rebuilds the initial velocity/acceleration. The CRT
  draw sites `0x00620a64` and `0x00620daa` confirm one draw on Start and
  one after each return, not a separate draw for the return leg.

Completion Stop `0x00620ea0` has a non-obvious difference from Scale:
target-mode Rotate writes the **`Attr_Add_Vel` vector**, not the primary
rotation, as its final pose. This happens even with the acceleration flag
disabled. The decoder therefore retains that vector independently of the
flag. Velocity-mode Stop leaves the accumulated rotation untouched.

The combat player now shares the phase implementation between Scale and
Rotate, keeps current rotations between updates, and implements the
rotation-specific acceleration and completion snap. An audit of the 499
owned EFT trees finds **846 Rotate tasks**, **24** with `Attr_Add_Vel`,
**24** with rollback, and **10** in target mode. First and second holds
are nonzero on 48 tasks each; no authored rotation time bias, inheritance
flag, or `LockedLookAt` flag is nonzero.

The billboard rotation getter `0x00605270` exposes its stored X angle
and zero Y/Z, and its additive and absolute setter `0x00605340` changes
only that X channel. The ordinary draw path (`0x006425e1..0x00642612`)
uses the channel in degrees as a local Z roll, then applies XY scale
and the camera-facing frame. Combat billboard quads now apply this
order instead of staying upright; nonuniform scale is applied after
roll, not baked into corners before roll. Native execution verified
both setters and nine angle cases with an oblique camera basis and
nonuniform scale. Across 499 original EFTs, 91 Rotate tasks bind to a
billboard and all have a nonzero primary X channel (e.g. CA43's `ggb3`).

`BillBordObject` reads `Attr_BillBord_AxisBillbord` as a strictly positive
integer (`0x00604ce9..0x00604d1e`) and stores the flag at drawing-object
`+0x0f` (`0x00641cd8`). The ordinary path (`0x006422e7`) faces from the
object toward the camera eye and uses camera up as the reference to
rebuild right and up. The axis path (`0x00642032`) instead keeps world
Y up and uses the horizontal eye bearing for right. An oblique-eye
native probe verified both basis branches with identity frame correction
and substituted RenderWare lookup, normalization, and matrix helpers.
Combat now uses these bases before applying local roll and XY scale.
The 499-file corpus contains 708 zero and 286 positive flag occurrences;
the positives appear in 143 files, including EFF20 through EFF24.

The Billboard reader (`0x00604b3e..0x00604e04`) accepts integers and
floats for dimensions, scale, position, and roll. It reads lowercase
`Position_x/y/z` and only `Rotate_x`. A native probe substituting only the
property lookup confirmed these keys, mixed numeric types, and defaults
of 16 for size, 1 for scale, and 0 for position and roll. The same probe
confirmed that RGBA defaults to white and keeps the low byte of each
converted integer, and that additive blend and render-last default on and
require a positive converted integer. The decoded byte is not the final
material alpha: the shared quad setter `0x006473e0` caps it at 254 on
initialization, replay and task writes for Billboard and SequenceAnim.
Native Set/Get probes in both builds confirmed the next task reads the
capped byte and RGB stays unchanged. Thunder and DynamicStrip store
their task color directly and do not use this setter.

`Attr_Center` defaults to 1 and centers the Billboard only when its
converted integer is positive (`0x00604e04..0x00604e34`). A native probe
ran the reader and shared quad corner writer: an 8-by-6 quad spans
local X from -4 to 4 in both modes, and Y from -3 to 3 when centered or
0 to 6 otherwise. Combat applies the bottom anchor along the transformed
up axis, leaving the original position for facing and distance clipping.
Afterimages use the same authored anchor when they recreate the geometry.
All 996 Billboards in the parsed EFT corpus are centered. The zero
center values in `H_TH06.1` belong to Strip objects, not Billboards.
The bottom-anchor regression uses synthetic Billboard geometry.

The Billboard constructor tries two texture lookups (`0x00604e48` and
`0x00604e6f`) and then builds its quad even if both return null. A
native instruction probe through `0x006476b0` substituted material
allocation and stopped at geometry allocation. Both branches requested
four vertices and two triangles; only a resolved texture called the
material texture setter. Combat now resolves Billboard textures in both
effect texture directories and uses an opaque white sample when neither
has the texture, preserving vertex color without an artificial glow.
The local 499-EFT corpus has one unresolved distinct Billboard texture
property across `H_B14_X02`, `H_XS011` and `H_XS018`. The regression checks
a missing texture and the shipped `CA43` texture.

Standard particle objects use the same two texture lookup stages
(`0x00612fdd`, `0x00613007`). A native dispatch probe with RenderWare
allocation substituted confirmed that the atomic path (`0x006453c0`)
still creates its draw object on a miss and only binds the texture
if present. The two per-particle quad paths (`0x006454c0`) pass the
nullable texture to the common quad builder. Combat now resolves
particle textures in both directories and uses the untextured sample
on a miss rather than radial glow. All 99 distinct authored particle
texture paths resolve in the local EFT corpus; the regression includes
the shipped `H_077` texture. Particle simulation and bounded world
admission are unchanged.

Billboards and SequenceAnim share this frame writer. It uses
`inverse(object_world) * object_local` in native row-vector order to
remove the parent frame from the facing directions, then normalizes
them in parent-local space. Local roll and XY scale are applied before
composing the axes back through the parent. A probe executing the
original world lookup and general inverse (`0x0069b370`) with parent
roll 90 degrees and scale `(2, 3, 4)` confirmed the axes in both modes;
the normalizer and vector/matrix products were substituted. The mesh
regression checks the center and edges of both object types with that
parent. The billboard scale setter (`0x006052d0`) and quad constructor
(`0x006476b0`) do not clamp the resulting width or height, and the
regression uses billboard edges outside the former 4–140 range.
Construction (`0x00604f08..0x00604f19`) also stores authored X and
Y scale directly. Emulation confirmed it preserves `(0.01, 0.01)`
and `(-0.125, 0)`. Combat no longer applies a `0.1` floor at creation
or restart. Eight shipped Billboards use `0.01` on both axes, across
`H_TH04.1`, `H_437_X01.2`, and `H_TL05`. The `H_437_X01.2` `ggb`
regression checks that its 64-by-64 quad starts and restarts at
0.64-by-0.64, not 6.4-by-6.4.
Of 996 authored billboard nodes, 784 sit inside embedded effects,
including 144 with a nonuniform authored ancestor scale. All 996 use
centered geometry. Running-original visual comparison remains open.

The CameraObject reader (`0x00606b32..0x00606e27`) accepts integers and
floats for position, LookAt, and Euler angles, all defaulting to zero.
Position uses uppercase axis suffixes; LookAt uses lowercase. Target
mode is enabled only after positive integer conversion. Native probes
confirmed these results with property lookup substituted, including
the iterator searches for Y position and yaw.

Unlocked, non-inheriting cameras ignore the authored LookAt direction.
The native frame update (`0x00607e82..0x00607ed6`) replaces rotation
with pitch about X, then concatenates yaw about Y and roll about Z
before translating the eye. Native matrix execution verified both CA6
shots and a three-axis control. Yaobow uses the resulting positive
forward and up vectors for the scene view, EFT billboard basis, and
combat screen projection/picking. Screen shake translates this view
without re-aiming it. Locked cameras normalize the target direction
without a one-unit minimum (`0x00607c5b..0x00607d4b`). The original
update in both builds assembled the same basis at separations of
0.25, 1, and 2 units with RenderWare publication stubbed. Combat
publishes all three and still skips coincident eye and target points,
where there is no usable look direction.

After constructing a locked frame, native CameraObject rotates it about
its forward axis by `Attr_Camera_Roll` (`0x00606d2f..0x00606d5a`,
`0x00607e20..0x00607e57`). Pitch and yaw do not replace the target
direction in this branch. For cameras authored locked, combat publishes
the rolled up vector along with the unchanged eye and target.
The original ground cameras `CA12`–`CA14` exercise the authored
180-degree roll.

The camera visitor copies the private frame's world matrix into the stage
camera (`0x00607074..0x00607093`). A locked frame therefore inherits its
parent's up axis as well as its eye and aim. Combat preserves that basis
for embedded effects, oriented roots and socket attachments, rather
than rebuilding a tilted root or socket shot against world up.

Inherited cameras save the live view at Start (`0x006070a0`) without
applying the authored Euler frame. Update (`0x00607020`) translates that
view in world space, consuming the current position write and resetting
the translation vector to `[0, 1, 1]`. An inherited Position write
replaces that vector rather than adding to it (`0x00607920`). Inherited
Rotate and Revolute writes do not rotate the live frame.

Start saves the scene camera for **both** inherited and private-frame
cameras (`0x006070a0`). Stop copies that object's saved frame back
(`0x00607120`); unloading goes through the same stop adapter
(`0x00606f60`). The snapshots are independent, not a global stack:
starting B over A, stopping A, and then stopping B restores the
pre-A view and then the captured A view. An active camera can write
again after another camera restores its snapshot. The combat player
applies this rule to explicit Stop, hiding a visible camera, tagged
interruption, nested shutdown, and effect retirement.

Locked target-mode cameras use the live named target and its authored
reference position separately (`0x00628190` and `0x00628110`).

The `TargetList`, CameraObject, and ThunderObject readers share the native
string-conversion path (`0x00432170` → `0x005f3660`). It keeps the encoded
bytes before the first NUL, converts integers to decimal, and formats
floats with the legacy CRT's six-decimal `%f`. Both original formatters
produce `0.007813` for the exactly representable tie `0.0078125` and
`0.000000` for negative zero. Playback compares encoded keys, so
different byte names cannot alias through text decoding. JSON inspection
decodes those same bytes as GBK, like other PAL4 effect strings.

The target delta is `live - parent_world_translation + LookAt - reference`.
Before constructing a nested camera's local frame, native maps
`live - parent_world_translation` as a point (`0x00607bb9`) and
`reference - LookAt` as a vector (`0x00607c31`) through inverse
parent-world followed by parent-modeling, then subtracts the two results.
Combining the inputs first changes the rounding: both original builds
produce X `16777216`, not `16777218`, in a nested probe with modeling
translation X `16777216`, live X `1`, and LookAt X `1`. The probe executes
the camera arithmetic and native matrix/transform code, substituting
target lookup and frame retrieval. Yaobow preserves the separate
point and vector operations. The Windows SSE point path pairs the X
product with the translation, while the vector path adds X/Y before Z.
With an oblique parent and offset, both Windows dispatch variants in
both dumps give local aim Y `0x407efe1e` instead of the scalar fallback's
`0x407efe1a`. The effect parent then transforms the eye
and basis into the scene. The same mapping applies to a top-level
effect parented to a socket: the camera uses the root's socket-local
modeling matrix and its separate composed world matrix. Both original
builds produced the local aim `[57, 3, -227]` with a translated,
Z-rotated socket, the native bind offset and X rotation, and a live
`T1` separate from its authored reference. The offline probe substituted
target lookup and frame retrieval.
Combat command and protect tracks bind `T1` to the live actor and
initialize the root from the actor's current position and its yaw
plus 180 degrees (`0x0053cf7b..0x0053d021`, `0x0053d16c..0x0053d205`).
The camera eye keeps that root while the locked target can follow
later actor movement.

`Monster.EFF_FINAL_HIT` assigns CA43, CA44 or CA45 to 23 entries in
`Pal4db.db`. `FinalHitPipeline` supplies the defeated monster to
`cbFinalHitTask` (`0x0056a837..0x0056a8c8`), which binds it to `T1`
(`0x0055ac35`), sets root translation from its current position
(`0x0055ac67..0x0055ac7c`), and starts the effect without setting root
rotation. The camera rig therefore keeps its authored orientation rather
than facing the actor's current heading. All three shipped tracks use
the target reference `[8, 0, 156]`.

Cast knockouts defer the death pose and final-hit EFT to their originating
impact. An outgoing model stays available until that cue even if the
simulation has already removed it; the final-hit camera binds that model,
not its reserve replacement. Simulation removal and reserve entry are
still synchronous.

Running the native pipeline (`0x0056a7a0`) with task factories and
queue insertion stubbed produced `Dead`, `DeadEffect`, and `FadeOff`
without an assigned effect. A nonempty assignment inserted `FinalHit`
between `Dead` and `DeadEffect`; this branch tests monster metadata,
not whether the monster was the last enemy. `cbFinalHitTask` starts
the effect and waits for that effect's completion (`0x0055ac83`,
`0x0055acd0`); the callback compares both words of the handle. Yaobow
waits for the exact registered root before starting EFF6 and the
2.5-second FadeOff sequence. A missing effect starts that phase immediately.
The defeated model stays available even after a reserve enters. EFF6
snapshots its live translation and uses uniform scale equal to the
load-time merged clump sphere radius times 0.025 (`0x0055a7d6..0x0055a83c`,
`0x0052a846..0x0052a865`). `DeadEffectTask` starts EFF6, discards the
local handle and returns success in the same call
(`0x0055a845..0x0055a86b`), so the effect does not add a separate action
gate. The final-hit camera's wait and the FadeOff task remain independent.
FadeOff waits 1.5 seconds, then writes white with alpha starting at 255 and
falling by 510 units per second (clamped at zero, truncated to a byte;
`0x0055a560..0x0055a617`). The model is fully transparent for the second
half of the one-second task before its visual is hidden or removed.
The task does not set a separate time scale. CA43–CA45 contain
camera tasks, while `EFF6` does not. Yaobow no longer overlays a
generic last-knockout close-up, shake, flash, or slow-motion timer.

On successful monster flee, `ae_fleed` (`0x0053d470..0x0053d51e`) starts a
separate one-shot EFF6 at the model's live position rather than its formation
position. It keeps default orientation and scale and discards the handle
without waiting for playback. The reinforcement handler `me_join_stage`
does the same for EFF7 (`0x0053d3a0..0x0053d462`); wave, reserve and
summon joins use that placement without adding an EFT action gate.
The level-up handler plays EFF17 at `hook_ef_pos` alongside the `Z16`
celebration, then discards the handle (`0x00542860..0x0054287f`).
The animation and the EFT are independent; EFF17 does not add a gate.

The manager updates root task groups (`0x0062f451` → `0x00630e50`)
before the camera-object pass (`0x0062f484` → `0x00631350`). Camera
Start removes the old registration and appends the camera to the class
list (`0x006070b9`, `0x006070fe`, `0x0062f866`, `0x00632aa0`); the
visitor runs `CameraObject::Update` in that list's order
(`0x00631387` → `0x00607020`). Two cameras starting in the same frame
therefore both save the pre-publication view unless a task restores
a different snapshot between their starts. A camera that starts late
can also take precedence over a camera from a newer effect.

Both original builds write the stage camera frame in that pass
(`0x0060704e` or `0x0060708d`) before the later sprite and particle
updates build camera-facing vertices through `0x00641e90`. Billboard
and SequenceAnim call it at `0x00605140` and `0x006155d0`; the point
particle path reaches it at `0x00645e25` and reads the camera frame
at `0x00642001`. Yaobow now publishes the camera after tasks but
before these object updates, so the mesh uses the new eye on the cut
frame without changing which view camera Start saves.

The original task group and camera snapshot adapters were executed
with CA45's authored clocks and stubbed stage pose copies. With
quarter-second ticks, the first shot starts at zero and completes its
Start task at 0.25 s. The second shot starts at 1.0 s and saves the
first shot; the first camera stops at 1.5 s, after the strict
one-second wait from 0.25 s. The second camera still publishes on that
tick. It stops at 4.25 s and restores the first shot it saved, not the
pre-effect view. The shipped CA45 playback test covers the cut and
restoration.

`WobbleTask` resolves the target's Position interface at Start
(`0x00627410`). Each running update (`0x00627430`) reads the unsigned
32-bit `GetTickCount` and writes `(0, sin(ticks * fps * f32(0.001)) *
range, 0)` in additive mode. There is no `2π` factor. An inherited
CameraObject replaces its pending translation; a private active
camera adds to its stored eye, while an inactive camera ignores the
write (`0x00607920`). The Stop callback only clears the interface.
Fixed-clock emulation executed both the task and adapter, including
negative range, inactive binding, and near-wrap clock input.

The reader defaults a missing or nonpositive FPS to 10 and preserves
signed range, defaulting to 0 (`0x00627490`). In the 499-file corpus,
all 94 Wobble bindings are cameras: 87 inherited and 7 private.
Combat applies the write in authored task order before camera
publication, not as a global XY shake. Non-Windows uses an elapsed
monotonic millisecond clock with a local epoch; its live phase is not
expected to coincide with a particular Windows boot clock.

`MessageTask` `ATK` is an impact cue, not a camera write. The spell
and stunt receivers (`0x005592a0`, `0x0055bd30`) compare the
message's `cbAttachCast` or `cbCast` owner to the receiving action.
An attach match enters the attach-cast callback (`0x00558b80` /
`0x0055b610`); a cast match enters the area or target impact path
(`0x00558420` / `0x00558540` for magic, `0x0055b070` /
`0x0055b180` for stunts). The dispatch probe verified attach priority,
area-cast dispatch, and no dispatch on owner mismatch. The callbacks
route to authored effects and actor impact; there is no generic camera
shake on the `ATK` beat. Combat no longer layers an XY shake over the
authored camera when it delivers that cue. Yaobow gives each cast a
distinct cue ID for its registered primary and delayed `EF1` roots.
Native `MessageTask::Start` (`0x0061d920`) reads `ID` from the task's
own group definition. The root manager writes it at registration
(`0x0063044a`), while an embedded group inherits the manager pointer
(`0x0060f87a`) but not the root definition's ID. A probe through
`0x00610280` delivered a valid root ID and `-1` for the embedded
definition, both to the same manager. The 499 shipped EFTs have no
authored effect `ID`; their embedded groups contain 20 `ATK` messages
and one `ENDACT`. Embedded cues therefore cannot
release the root's hit or unlock the owner's action. Only matching `ATK`
messages can release pending hits early; other cues retain their timer
fallback. The `H_401_X01_1` regression checks the 0.2s impact, unchanged
view, and separation between two casts from the same actor using the
same effect. Native `ENDACT` receivers also check ownership before
setting the action's completion byte (for example `0x00559576` →
`0x005595df` for magic). The effect-play-end callback (`0x00559610`)
also sets that byte if the `cbCast` lookup returns the owning action.
The magic completion predicate (`0x00558a40`) requires the latch,
the base action check, and no registered effects
in its five handle slots (`0x005566d0`, `0x006392e0`). Twenty-four native
predicate fixtures covered both latch and base-action values, each
occupied slot, and an empty handle list. Yaobow checks those gates at
the action level. A matching cast root's `ENDACT` or retirement sets
the latch; a numbered attachment or unregistered root cannot set it.
The manager calls play-end (`0x00631012`, `0x00631097`) before advancing
its root iterator. Yaobow delivers finite-root play-end at retirement,
not at task teardown. Play-end and authored `ENDACT` share the cue order, so neither
overwrites the latch reset from a later attachment `ATK` in the same tick.
Retirement still uses the existing host fallback where an indefinite
effect's native stop owner is unknown.

Native `MessageTask::Start`
(`0x0061d920`) calls the manager synchronously, and the magic attachment
receiver can register a cast root before returning (`0x00558bf1`).
Registration assigns an increasing root ID (`0x006303a5..0x006303d2`).
The one-shot manager scan reads the current node's successor only after
the task-group callback returns (`0x0063123d..0x0063127d`). In both
builds, substituting only the task-group update to insert a ready root
while visiting ID 10 yielded updates `10, 11` in the same scan for a new
ID 11; inserting ID 9 instead yielded only `10`. The visited new root
received the full frame delta. Combat now delivers owned root messages
at the task boundary, resumes the emitting root if it survived, then
follows the live registration order. A cast root started by an attachment
message receives the same frame's delta without re-ticking existing roots.
The regression removes roots on both sides of the cursor and verifies
that the interrupted task list resumes before the appended root is polled.
Unowned messages still cannot reach the combat receivers.

The base animation check (`0x00555ae0`) is not an elapsed timer. It
accepts a different current clip name (case-insensitive), or a positive
native animator status for the same clip (`0x0052b980` → `0x00668ea0`).
The animation update writes status 0 on ordinary advancement and 1 at
the end boundary (`0x0066834b`, `0x00668361`, `0x00668386`). A numbered
slot counts only while its handle is in the manager's registered map
(`0x006392e0`). Smooth stop removes that registration (`0x00639c2b`)
before moving the visual tail into the drain collection (`0x00639c30`).

The magic and stunt attach-cast callbacks clear the latch on entry
(`0x00558ba6`, `0x0055b636`). The `hook_area` branches attach both
`cbCast` and `cbTarget` metadata to a live cast root (magic
`0x00558c4d`, `0x00558ca7`). If that root fails to start, those
branches set the latch and invoke the area impact handler immediately
(`0x00558d28`, `0x0055b7bc`), rather than waiting for a nonexistent
play-end. The magic group branch invokes its target impact before
advancing the roster iterator (`0x005591b5..0x005591e0`). Yaobow
delivers pending impacts without a live root at the launch cue, before
later EFT notifications and independently of the safety timeout.
The shared latch is not a count of unfinished cast roots.
Native magic and stunt actions start with the latch set
(`0x00564fd9`/`0x00565032`/`0x00565083` and
`0x00569172`/`0x005691f0`/`0x0056923e`). Their animation marker
handlers lowercase the name, then match the `atk` prefix, not the
whole name (`0x00558ae0`, `0x0055b570`). The match invokes attach-cast
and clears the latch while attempting to start the primary effect.
Emulation of both native branches accepted `atk` and `atk2` and passed
`attack`, `at`, and `ef1` to the shared marker handler. An attached
effect's `ATK` can also invoke attach-cast; it is not itself a per-target
impact. A primary `cbCast` effect's `ATK` uses the area's impact path
for `hook_area`; otherwise it reads the effect's `cbTarget` pointer
and impacts only that actor (`0x0055942a..0x00559454`,
`0x0055beb7..0x0055bedf`). Both receivers apply the impact inline.
Yaobow drains delivered `ATK` messages in emitted order, keeping
simulation event order within a single impact and checking safety
timeouts only after authored messages.

The shipped corpus makes multiple callbacks a gameplay requirement:
51 of 499 root EFT definitions contain more than one `ATK` message
(`H_XS011.eft` has six; `H_TM04_3.eft` has seven). Fourteen unpacked
actor AMFs likewise have multiple `atk`-prefix markers, including the
eight on `103/T06` and the two on `104/Z03` (`ATK` at 0.275862 s,
`ATK2` at 0.620690 s). Each received physical marker calls `0x00556f20`
(`0x0055750d..0x00557518`). The single-target branch passes the task's
stored target (`+0x40`) directly to the resolver at `0x00557061`;
it does not run target selection again between markers. The group
branch opens a fresh iterator from that target's side on each callback
and checks virtual life state via `0x005844e0` before invoking the
resolver at `0x00557012`. This outer check rejects state 3; Conceal
is handled inside the attack path, not by choosing a replacement.
Counter admission begins separately in EndAttack (`0x005643e6`); the
combo branch copies the action's actor and target into a new task
(`0x00563f1f..0x00563fd3`). Yaobow resolves live physical gameplay at
each owned AMF marker, delivering its damage, reaction and knockout
to the existing strike owner. A single-target strike does not switch
to a reserve after a knockout. A group strike can see the entered
reserve at a later marker. Separate combo and counter strikes have
their own markers and numbered effect slots. Headless and Quick
Combat retain their synchronous resolution paths. The magic and
stunt receivers likewise call the skill application on each accepted
primary-root message, not just the first.

Yaobow queues the root candidates on cast entry and starts them from
the live AMF cue or the owning numbered attachment's `ATK`. A replaced
clip cannot deliver its queued animation cue. Both original marker
handlers invoke attach-cast on every match, and attach-cast clears the
latch before registering fresh roots. The area path uses a local
handle, not a numbered slot, so the new roots don't replace the
previous ones (`0x00558ba6..0x00558ca7`, `0x0055b636..0x0055b73b`).
Yaobow retains the authored launch for repeated cues on the same
live action. Its unauthored fallback is still one-shot. In live combat,
if an impact root cannot start, the matching gameplay impact resolves
at the launch cue. A cast without an AMF launch cue falls back at
retirement if the caster is still present and alive. An interrupted
authored launch does not synthesize a hit, and a loaded root without
an `ATK` does not get a gameplay impact from a presentation timeout.

The shipped primary cast inputs are `TARGET_EF` and `TARGET_BIND`,
not `EFFECT`: the native magic launch reads the pair at `+0x78/+0x88`
and stunt at `+0xb0/+0xc0` in both area and per-target branches.
The local database has 126 populated magic pairs (31 `hook_area`,
95 `hook_ef_pos`) and 121 stunt pairs (16 `hook_area`, 105
`hook_ef_pos`). `EFFECT` is empty in all 143 magic and 218 stunt rows.
Yaobow carries the selected roster independently of HP changes and
registers one area root or a separate root per selected actor. An
area root's `ATK` resolves against the live target scope; a per-target
root resolves only for its bound target. Every accepted notification
runs the impact, without charging again. The cast holds turn settlement
and ATB until it retires; headless and Quick Combat still resolve
synchronously. A magic miss does not start a physical lunge that would
interrupt the cast. Repeated per-target launches reevaluate the selected
scope against the active roster, so a group repeat can include an
entered reserve but a single-target repeat does not retarget it.
Native admission uses `0x0052df90`, with the target-kind-5 exception
(`0x00558d8f`, `0x00558ff7`, `0x0055ba8b`). Conceal is a separate
impact check; it does not suppress root registration. Launching a
root does not itself repeat gameplay when playback starts normally.
Native single-target impact applies the attached skill through actor
vtable slot `+0x108` (magic `0x005585d1`, stunt `0x0055b1d0`);
the resulting resource notifications drive both recovery numbers through
`0x0053fa50`. Yaobow queues cast HP/MP recovery popups and the existing
HP recovery effects with the same action/target cue used for damage.
Area cues release all queued recovery for that cast; a per-target cue
releases only its target's. The immunity popup (`0x0053f810`) also
waits for the originating impact when the attached skill triggers it.
Non-cast recovery and immunity remain immediate. Cast status changes
likewise wait for impact. Native `onAddState` and `onRemoveState` start/stop the matching
attachment before posting the state notification (`0x0052c2e3`,
`0x0052c333`). Yaobow preserves the simulation's remove-before-add order
and excludes pending attachment keys from snapshot reconciliation until
delivery. Knockout and actor removal still clear residual attachments.
The impact target and the event recipient can differ. For example,
Skill function `9106` adjusts the victim and caster in the same impact
(`0x0057f2fc`, `0x0057f311`, `0x0057f33c`, `0x0057f351`).
Yaobow preserves the originating cast target for skill and reaction
events, so the victim's root releases the caster's recovery numbers
without moving those numbers to the victim. Only events within the
impact's span inherit its cue; later events in the same simulation
batch do not. The native revive's `9100` stat write runs from the cast
impact through the `EAST_E` attribute (`0x0057f081`, `0x0057f0af`,
`0x0057c130`), before attached HP recovery. Yaobow likewise keeps the
visual actor fallen until its cast recovery cue. The cue restores the
idle model before the next queued status attachment; non-cast revival
stays immediate. In live combat the owning root notification now runs
the gameplay callback before presenting its resulting events; each
subsequent callback sees the state left by the previous one. Physical
AMF markers similarly resolve within the same strike owner.

Support items apply and consume inventory through `UsePropertyTask`
on the owning `Z08` animation's `atk` prefix (`0x0055ccbc..0x0055cce3`,
`0x0055c5ea..0x0055c650`). The shipped `101/Z08` fires at about
0.551724 seconds. Live support items now wait for that marker; a
replaced clip, or a clip without an `atk` marker, does not consume an
item or apply its skill when it finishes. Headless and Quick Combat
still apply it immediately.
Z08 also registers `ae_attach_effect` and `effect_end` listeners
(`0x0055c9b0..0x0055ca09`), not the offensive task's `ENDACT` message
listener. A selected-target `EFF14` attachment records its exact
handle and clears the completion flag (`0x0055ce20..0x0055cf88`); only
the matching PlayEnd sets the flag again (`0x0055cfd0..0x0055d0a5`).
The completion predicate also requires the base clip and numbered-slot
checks (`0x0055cda0` → `0x005566d0`). Combat preserves that distinction
when a Z08 item registers a selected-target `EFF14`; it neither treats
`ENDACT` as PlayEnd nor adds the offensive nested handle gate. The
listener skips `EFF13` and tests specifically for `EFF14`
(`0x0055ce6b`, `0x0055cec5`, `0x0055cef7`, `0x0055cf5a` in both local
builds); it does not latch other skill visuals. In the shipped
`Property` table all 214 non-offensive rows have `TARGET` 0 (self),
1 (one ally), or 3 (all allies). The item task only starts `EFF14`
across teams, stock battle AI does not choose items, and none of
the seven shipped `Z08.amf` clips contains an EFT cue. No stock
support-item route to this latch was found in the local data.
The stock item visuals come from an attached skill, not the item's
top-level `Skill.EF`. Across the `Property.PA_ATTACHED_SKILL` chains in
the inspected database, the visual-bearing rows use `EF1`/`BIND1` with
function `9132`; no row in those chains has a nonempty `EF`. Function
`9132` passes `Skill+0x64` and `+0x74` to the target actor's attachment
slot `+0x180` (`0x005803c0..0x005803db`, target argument pushed at
`0x0058972c`). It then invalidates only the temporary handle
(`0x005803e5` → `0x006392d0` → `0x00639a00`). Combat plays this cue when
the skill function executes, at the authored target bind, without
adding it to the item's completion gates. Property `3000`, for example,
recovers HP and then plays `17062`'s `TX2` at `hook_ef_pos`.
The shared dispatcher emits `ae_call_fun_id` from the caster's
pre-skill callback (`0x00589712` → `0x0052c230`). In both local builds,
the only direct reference to the event-name pointer at `0x008b4758`
is that producer. This does not rule out a computed subscription and
does not establish a generic `Skill.EF` listener. The existing generic
fallback is unchanged.
The shared actor binder registers one repeat in the combat context's
effect group (`0x0052e041..0x0052e05d`). Finite cues such as `TX2` retire
on task completion; the shipped `9132` rows `17101` and `17102` instead
name indefinite roots (`H_113`, `H_193`). Combat keeps those registrations
until group teardown rather than estimating an end from their finite
tracks. `Pal4db.db` links `17101` and `17102` from passive stunts `15098`
and `15099`, respectively. Their skill triggers are `ESTT_EVER_LASTING`
and `ESTT_BOUT`, not `ESTT_USE`. The three shipped database members have
no other direct references to those skill or stunt IDs. The asset
regression injects the cue events directly; neither that test nor the
database links establish that a stock encounter grants either stunt.

Offensive cast items arm their clock and launch `EFF15` on `Z09`'s
`atk` prefix (`0x0055e234..0x0055e2d2`). The task accumulates delta only
after arming and applies the item once at elapsed `> PA_ATK_DELAY`.
Both local builds compare the elapsed sum at the 24-bit precision set
by RenderWare (`0x0055e37d..0x0055e3b1`). At a 0.125-second delay,
elapsed 0.0625 plus delta bits `0x3d800001` rounds to equality, so
the item is not applied. Delta bits `0x3d800002` from the same
elapsed time advances past the delay and latches the item. The
throw's separate flight deadline remains inclusive. `EFF15` messages
do not apply the item. A
cross-side impact launches `EFF14` on `hook_ef_chest`. The native
registration filters by effect and selected actor, stores the exact
handle, and matches it in the completion callbacks
(`0x0055e460..0x0055e5c8`, `0x0055e60b..0x0055e6c5`,
`0x0055e713..0x0055e747`). Yaobow likewise waits on the selected
target's effect instance when registered. Manual group-item commands
carry an anchor independent of the live impact roster: all-allies
stores the caster, while all-enemies stores the opposing roster
iterator's current first entry, with no per-target life or Conceal
filter at this step (`0x0057bcd0`, `0x0057bd05`, `0x0057bd36..0x0057bdd1`).
The command forwards that actor through `0x0057b84f` / `0x00566460` to
the item task (`0x00569cc2`, `0x00569d59`), which uses it to select
the `EFF14` callback and, for throws, the projectile destination.
The offensive item command adds a separate face task before `Z09`
when the caster and stored target differ (`0x00569c27..0x00569c78`).
It snapshots the target's live position for `TARGET=2`, or the
target-side center for `TARGET=4` (`0x00569b29..0x00569b6d`).
The face task writes yaw at once (`0x00559fd0..0x0055a279`), unless all
three offset components are below `0.0001` in magnitude. It normalizes
both the 3D offset and +Z through the RenderWare lookup before taking
their angle. Both originals' model setter receives 179.23613 degrees for
a straight 150-unit turn toward -Z, not 180 degrees. In both builds
the oblique offset with bits `[0x400a0cc1, 0x411f2f99, 0xc0d0a8e9]`
publishes yaw `0x42f545c6` after startup, rather than `0x42f549cb`
in the wider CRT mode. The game-time squared-length rounding changes
the reciprocal-table entry before the angle calculation. Facing the
group center does not change the projectile or callback target.
The native AI item builder would pass its selected candidate as the
anchor (`0x0056185e`, `0x00561897`), but stock role and monster AI both
use a null-returning property selector (`0x00562120`, vtable slot
`+0x30` at `0x008468c0` and `0x008468f4`). The cure, attack and other
handlers only invoke the builder after that selector returns a
candidate (`0x0055f704`, `0x0055f931`, `0x0055fb64`). Both local
original dumps agree: these AI handlers do not issue item commands.
The same handlers select one eligible magic and one eligible stunt
independently, resolving each candidate's target before adding its
command to the final list. Each nonempty ability pool uses a wide
1,000-step MT sample (`0x00561ad6`, `0x00561c76`, `0x00561e82`,
`0x00562085`). The final nonempty command list uses a separate MT
remainder draw, even with one finalist (`0x0055f76c`, `0x0055f999`,
`0x0055fbcc`, `0x0055fee5`, `0x005600b5`).
At impact, `UsePropertyTask` consumes inventory before querying
targetability on that same stored actor (`0x0055c5f7..0x0055c609`).
Conceal rejects the query (`0x0052b220`, `0x0056d770`, `0x0056d000`).
If the anchor passes, the group loop checks each member's life state
but does not repeat the Conceal query (`0x0055c7ae..0x0055c80b`).
That allows the item hook and `EFF14` on a concealed non-anchor even
if the individual skill rejects the resulting HP delta (e.g. `9118`).
For each target, the item hook and skill call precede `EFF14`
registration (`0x0055c640`, `0x0055c650`, `0x0055c6ff`; group
`0x0055c7fa`, `0x0055c80b`, `0x0055c90c`). Yaobow presents the
skill outcomes before registering that target's `EFF14`, using the
original target ID even if the skill has already promoted a reserve.
The attached skill dispatcher likewise keeps its original target across
each callback and follows `ATTACHED_SKILL` without resolving the roster
slot again (`0x00589700..0x0058977b`). For stock group item `3087`, a
lethal `7287` hit can promote a reserve before `17078` plays
`H_482_X01.2`. The cue uses the defeated actor's frame, not the
replacement's, and still precedes that target's `EFF14` registration.

Offensive item completion also checks the nested `UsePropertyTask`
handle (`0x0055c590`, `0x0055dacd`, `0x0055e3d9`). A single-target
impact stores the returned `EFF14` registration; a group impact
overwrites that field on each cross-side target
(`0x0055c707`, `0x0055c914`), so only the last returned handle
participates in this second gate. `ENDACT` can release the selected
target's callback latch, but cannot release the nested gate while
its exact registration still exists.
The throw and offensive cast predicates (`0x0055dac0`, `0x0055e3c0`)
do not wait for the clip or the five numbered attachments once the
item has been applied and both effect gates clear. Their Stop virtuals
(`0x0055cdf0`, `0x0055e430`) remove listeners and hard-stop those slots
through `0x005566a0`. Yaobow releases the action on that boundary
without treating ordinary clip replacement as destruction.

Their Update virtuals check clip and numbered-slot readiness separately
(`0x0055da40..0x0055da53`, `0x0055e350..0x0055e363`,
`0x005566d0..0x00556700`). Once that check passes, the caster can return
to idle even though the flight or cast delay still owns the item action,
or an impact registration still holds it. Recovery does not apply the
item or release its effect gates. Both Update virtuals pass the
position-reset flag to actor recovery. The role and monster adapters
restore the caster's own formation slot (`0x00538f7e..0x00538f98`,
`0x005314fe..0x00531518`; slot getters `0x00537a90`, `0x00530d40`).
The role adapter also restores its idle yaw: 180 degrees, plus 26 for
formation slot 2 (`0x00538f9b..0x00538fd5`). The target-facing yaw is
not retained while the offensive item finishes.
The monster adapter instead aims 300 units beyond the party center
along the monster-to-party center line, using the RenderWare direction
lookup for both that line and the look-at angle (`0x0053151b..0x005317a4`).
Both original builds produce the same yaw for all six monster slots;
Yaobow agrees within one `f32` rounding step.
The monster item regression injects the action; stock monster AI does
not issue it.
Monster recovery requests `z01` unconditionally (`0x005317a9` →
`0x0052b6e0`), even at low HP. The sleep/bound `z10` and low-HP `z11`
branches belong to the separate role adapter (`0x00538fda..0x00539045`).
Role idle, portrait tint, and protection use the same HP classification.
The native state update (`0x005845b0..0x00584617`) rounds current HP to
binary32, then divides by the integer maximum without rounding the
quotient before comparing it with the binary32 20% and 40% cutoffs.

When a turned-back actor recovers, the role and monster ally scans
restore the formation position and yaw of allies in the default `z01`
clip, even if an ally's turned-back flag is already clear
(`0x00539045..0x005390dc`, `0x005317ba..0x00531851`; the default name
is initialized from `0x008b77b0`). Allies still playing an action
such as Z09 keep their own facing until recovery.

Offensive throws start `EFF13` and a single projectile on the first
owned `Z09 atk*` (`0x0055d990..0x0055da31`). The model and texture come
from the property row (`0x0055d518..0x0055d554`, `PALObject`). Its
origin is the source position plus 0.6 times the actor bounds' upper
Y (`0x0055d559..0x0055d598`); the bounds field is the max Y of the
transformed AABB (`0x005f8e20`, `0x006a5230`), not the interaction
radius. Both local builds read the same upper-Y field as the `OM03`
cursor (`0x0052b940`). Yaobow samples the visible caster model's
transformed upper Y at launch, including pitch and vertical translation.
Both launch endpoints use the current action model's position
(`0x0052b8b0`, called at `0x0055d566`, `0x0055d5a0`, `0x0055d5bc`).
The role's alternate-model switch replaces that position owner at
`0x005393bd`. A hidden base model is not a projectile endpoint.
The launch uses RenderWare's table-based direction and length
(`0x00694260`, `0x00694370`) for the difference between the actor
positions. It multiplies the normalized direction by 600 and the length
by the authored `1/600` float constant. The runtime x87 mode rounds
the launch-height product before addition and each squared term and sum
before the table lookup. In both builds the path with component bits
`[0x400a0cc1, 0x411f2f99, 0xc0d0a8e9]` yields velocity bits
`[0x42d6153a, 0x43f6dc2d, 0xc3a1ca8e]` and duration `0x3ca5146b`,
distinct from the wider CRT mode. With allocation substituted,
both original initializers and lookup routines give a nominal 150-unit
throw a duration of about 0.250022 seconds, not 0.25. The projectile advances
linearly by velocity times delta and applies the item once when the
stored elapsed time reaches distance divided by 600
(`0x0055d59d..0x0055d63a`, `0x0055d660`, `0x0055da40..0x0055daac`).
Both builds keep the X and Y products in x87 registers while spilling Z
(`0x0055d68f`, `0x0055d69e`, `0x0055d6b3`, `0x0055d6c1`). In the
RenderWare runtime precision mode all three products round before
addition. Executing the movement callback in both builds with only its
model publisher substituted gave zero on all three axes for position
`-1`, speed bits `0x3f7ffffe` and delta `0x3f800001`. In the wider CRT
mode, the X and Y axes instead retained residual bits `0xa8800000`.
This is not a collision test or a homing arc. The model stops moving
on arrival and is released on action cleanup (`0x0055d3cb`,
`0x0055d6f0`). The live throw uses its selected opponent's exact
`EFF14` completion, not `EFF13`; a missing projectile drawable does
not prevent the flight clock or impact from running. Headless and
Quick Combat still resolve throws synchronously.
All seven shipped `Z09.amf` clips contain `ATK`. Without it neither
native offensive clock starts, and their completion predicates require
the applied flag (`0x0055dac3` and `0x0055e3c3`). For a missing or
modified marker, Yaobow closes the idle action without a synthetic
impact, preserving inventory and targets instead of holding the turn
indefinitely. This graceful cleanup is not a native completion claim.

The caster effects do not own the impact, but their placement still
uses `playEffectAtBind`: `EFF13` snapshots `hook_ef_pos` on the caster
(`0x0055d4a8..0x0055d4c4`), and `EFF15` uses the caster-side
`hook_area` (`0x0055e2b6..0x0055e2d2`). The same bind placement is
applied regardless of whether a root has a gameplay callback owner.
The throw and cast discard their returned caster handles, and the
sequence's completion scan checks tasks and actor action states rather
than all active effects (`0x005282b0..0x0052843e`). These caster-only
visuals can stay active without holding ATB independently of the item.

`EFF14` uses the named-frame branch of `playEffectAtBind`
(`0x0055c6ff` → `0x0052e1d1`). It sets local X rotation to 90 degrees
and parents the effect frame to the target's live chest socket
(`0x0052e1df..0x0052e1fc`, `0x0052e2b6..0x0052e2cb`,
`0x00662e6e..0x00662e8d`). The root keeps its reset local offset
`(0, 1, 1)`; if the named frame is absent, the root stays unparented.
Both impact branches set local scale after binding (`0x0055c675` →
`0x0055c788`, `0x0055c82f` → `0x0055c959`): the target monster's merged
clump sphere radius times 0.025, or unit scale for a party target. This
scales the effect basis, not the offset. Neither transform changes the
registration that owns item completion.

The cast's direct bind follows the target actor's virtual
`playEffectAtBind` path (`0x0055672f`). For `hook_area` the bind calls
vtable slot `+0x1c0` (`0x0052e0b6`): monsters return the fixed
`(41, 0, -148)` center (`0x00530d30`), and party members return
`(8, 0, 156)` (`0x00537ab0`). Neither uses the target's own slot
or current position. `hook_ef_pos` instead copies live target X/Z,
writes Y=2 (`0x0052e116`), and copies the target's Euler rotation
(`0x0052e1bd..0x0052e1c7`). Yaobow uses both position paths and
snapshots the full rotation for `hook_ef_pos`.
The original creates the target root before its impact can retire
that actor (`0x0055902c`, `0x0055bac2`; knockout replacement
`0x0057a490..0x0057a75a`). For synchronous simulation fed into
presentation, the first launch can use the selected actor's
pre-removal bind frame if the model is gone. It keeps the
original target ID, never binds to the reserve, and uses live frames
for actors still present. Repeat position cues cannot reuse retired snapshots or release a
pending impact ahead of its first root's cue. Area repeats use the
original target side's fixed formation center even if that actor has
since left; the native area branch runs before per-target eligibility
(`0x00558bc4..0x00558bf1`).

The stunt vtable also uses `0x00558a40` for completion. Basic attack,
magic, stunt, and item animation callbacks pass non-`ATK` messages to the shared
handler at `0x00556170`. `efN` starts an attachment from the event
data and installs it in slot `N` (`action + 0x60 + N * 0x18`); a
successful replacement stops the previous live handle. `efsN` stops
the currently registered handle in that same slot (`0x00556222`).
The temporary `cbCast` handles registered by the cast callback are
distinct from these numbered animation-attachment slots. Combat reads
the companion AMD descriptor's `ef` and `bind` strings by cue name
rather than substituting the skill table's `EF1`. All 131 shipped AMDs
share the same layout: a four-byte signature followed by counted marker
records with length-prefixed string keys and values. Combat pairs
these with AMF timestamps, retaining zero and measuring a running
stunt's cue from the action clip rather than the approach clip.
The asset regression covers the missing descriptor on `104/J01`,
independent slots 1–3 on `104/T02`, and two zero-time starts on `104/T04`.
Failed replacement preserves the prior attachment; successful
replacement or `efsN` detaches only its slot and allows the visual
tail to drain without blocking the action. The asset regression also
checks that replacing an active slot with `H_215` leaves the old
attachment's age and frame intact when required-clump preparation
fails. An attachment's `ENDACT`
cannot stand in for cast completion. Numbered effects now use live
markers from the selected clip's controller, not a separate countdown.
The clip owns its marker queue and releases it on replacement. Attack
and stunt approaches do not start that queue until the action model
actually begins playback. Zero-time markers are delivered during the
first pose publication, including when an approach consumes the
entire frame.

A local AMD/AMF and EFT audit found 28 resolved numbered uses with
authored negative or rollback root tasks; 26 have a matching stop
marker. The other two (`105/T03` → `H_TM03.1` and `105/T05` →
`H_TM05.2`) bind their only negative task to a dummy clump, so the
admitted group is finite and retires after delivering `ATK`.
For example, `104/T01` starts indefinite `H_TH01` at 0.061s and
stops it at about 1.828s. Yaobow suppresses the estimated cutoff only
while the current clip can still deliver that slot's stop; finite
groups can still retire naturally. The authored stop keeps its smooth
tail. Clip interruption or a missing stop leaves the host fallback in
place unless the action has an independent slot cleanup path. Live
offensive items keep indefinite numbered slots registered until their
verified task Stop, which hard-stops all five slots without waiting for
them; finite groups still retire naturally. Smooth stop removes the
registered handle (`0x00639c02..0x00639c2b`)
and transfers the effect to the detached countdown queue. Expiry there
does not dispatch PlayEnd (`0x006312bd..0x006312fc`), unlike retirement
in the attached pass. This transfer still happens when the task group
has already finished: the drain routine returns zero (`0x00629c2e`),
and smooth Stop queues that value (`0x00639c30..0x00639c3e`). A looping
root stopped between task teardown and reprepare therefore returns to
the cache on the next detached poll instead of replaying.
The native base-action destructor (`0x00556030`)
and task Stop virtual (`0x005566a0`) instead hard-stop all five handles.
The task runner calls Stop after the completion predicate succeeds
(`0x005ec114..0x005ec129`); changing the clip alone is not destruction.
That Stop marks the task finished. A later group poll counts tasks
already finished and deletes the child list via `0x005ec190` once all
have retired. This differs from early pipeline deletion: the
`RemoveMutexPipeline` branch of action admission (`0x00562bc0`)
marks an active pipeline with the same locked actor inactive
(`0x00562c9e..0x00562ca1`). The scheduler then skips its task poll
and invokes its deleting destructor without the normal continuation
(`0x00562d32..0x00562d47`, `0x00562d5f..0x00562da9`).
Combat start, QuickEnd, and combat-system release explicitly disable
and clear the main pipeline list (`0x00574984/0x00574993`,
`0x0057aa80/0x0057aa8f`, `0x00574829/0x00574838`). Release clears the
effect group separately afterward (`0x00574843` → `0x0053dbc0` →
`0x0062f260`). In both builds, admission appends pipelines
(`0x00562cc1..0x00562ce4`) and teardown destroys them from the front
(`0x00562e10..0x00562e59`). The action destructor returns its numbered
roots to the manager cache in slot order before group release
(`0x00556063..0x0055607a` → `0x00639a80` → `0x0062c2e0`).
Yaobow applies this order on battle deactivation: registered numbered
roots return in action and slot order, then other attached roots, then
detached tails. A replaced or stopped slot's tail is no longer an
action-owned registration and returns in the last phase. The verified
mid-battle path requires admitting a replacement pipeline for the
same actor; no original path has been established from a generic
clip change, knockout, or roster removal alone. Yaobow serializes
ordinary live commands behind the pending action and does not have
a corresponding replacement admission to hook. Do not equate its
Quick Combat toggle with the original's separate QuickEnd handler.
Magic and stunt Stop also unregister their effect event listeners
(`0x005589a0`, `0x0055b540` → `0x00558790`). A primary root can still
render after the shared latch releases the action, but its late `ATK`
no longer drives that action. Yaobow retains the separate presentation
timeout for simulation events it has already resolved.
The base physical attack task dispatches impact from the live `atk`
AMF prefix (`0x005574ec..0x00557518`). Its presentation cue uses the
matching animation owner, not another attack's marker. A timer remains
as a fallback for missing or interrupted playback; simulation damage
is still resolved before the presentation cue.
The primary physical knockout follows that same cue: it starts the
defeat pose and final-hit effect after the hit reaction, while simulation
and reserve entry still run once, synchronously.
`EndAttack` schedules the counter through the physical attack pipeline
(`0x005643e6..0x00564591`). Yaobow presents the counter label and starts
its own strike only after the provoking strike and its combo finish;
the counter summary does not independently replay an animation or impact.
The combo continuation returns another `PhysicalAttack` task
(`0x00563ee8..0x00563fda`, vtable `0x00846940`) rather than replacing the
current animation. Yaobow queues consecutive strikes from the same
actor, retains a separate marker and five-slot owner for each strike,
and starts a same-target melee follow-up from the existing strike
position after the previous impact, clip and slot registrations finish.
AttackActionTask uses the base five-slot completion predicate
(`0x00846a0c` → `0x005566d0`). Yaobow retains the action owner through
the melee hold so run-back also waits for those registrations. A
stunt additionally waits for its cast latch; unrelated action slots
and detached tails do not hold the return movement. Idle recovery
likewise waits for the current action's registered slots and cast
latch rather than replacing its pose while either is still pending.

The numbered attachment handler has two placement branches.
`hook_ef_pos` copies the actor's current position and rotation
(`0x005564a1..0x005564d3`); it does not apply the fixed Y=2 rule
from the separate direct bind API. Both position hooks snapshot all
three model angles (`0x0052b920`) with replace mode, without copying
model scale or parenting to the model. The model and EFT frame
builders apply the same X, Y, Z post-concatenations
(`0x00665875..0x006658b1`, `0x00629cec..0x00629d3a`).
A mixed-axis native probe with nonuniform model scale, substituting
the RenderWare multiply dispatch and unit-axis normalization, matched
the root basis after removing model scale. Yaobow snapshots the
normalized basis of the visible model for both position hooks.
For a resolved named hook, the
handler applies local X+90 and parents the effect frame to the model
socket (`0x005564da..0x0055652c`, `0x00662e6e..0x00662e8d`).
The root reset (`0x0062882e`) sets local translation `(0, 1, 1)`.
Executing the reset and the rotation setter (`0x00627f90`) confirmed
that rotation preserves this translation. With no matching frame
the lookup returns without parenting (`0x00662e36..0x00662f00`), so
the root stays at `(0, 1, 1)` in world space, not on the caster.
The native visitor reads geometry UserData from each atomic, not the
display name of its attached frame. Initialization flags an atomic as a
hook when its geometry string starts with lowercase `hook_` and is
longer than five bytes (`0x00662b60..0x00662c1e`). Across 311 shipped
actor DFFs, all 12,249 geometry string arrays were single values named
`name` in slot zero. The binder truncates each candidate to the bind's
byte length and then compares bytes
(`0x00662cca..0x00662ce4`, `0x00662d52..0x00662e08`, `0x00406260`).
It stops at the first flagged match; the streamed clump reader prepends
atomics (`0x006b6e9b..0x006b6ef6`), so the last matching atomic in stream
order wins (`0x006b6020`). An empty name matches the first eligible hook
when the caller enters this binder, not a body mesh. Yaobow records
the geometry names and indices before filtering renderable atomics and
parents to the winning atomic's frame on the visible action model.
The stock actor `101` regression covers `hook_ef_bottomShape`, ambiguous
prefix `hook_ef_` (left hand), and an empty status bind (left weapon).
Case-insensitive special hooks and weapon-model lookup are separate.
The smooth-stop path copies the full root world matrix before drain
(`0x00639bc0..0x00639bf0`); the detached tail keeps that position and
basis when the socket moves. Yaobow dispatches numbered markers after
publishing the visible model's skeletal pose and world transforms.
Live Windows comparison of the original event/pose order remains open.

`SlowMotionTask` accepts signed integers and floats, storing an unclamped
float (default 0). Targeted emulation of the reader (`0x006231f0`)
confirmed both input types with property lookup substituted. The task
dispatches only from Start (`0x00623180`). The CameraObject
adapter (`0x00607f80`) forwards an object-name/ID pair and the scale to
its owning group even when the camera is inactive. Both battle group
vtables select `0x0053dc40`, which ignores the pair and writes the
shared scale at `0x008e0e6c`; the base group discards the command.
Emulation of the adapter and actual callback confirmed a `0.04` write
from an inactive camera with ID `-1`, an ignored base-group command,
and successive negative-scale and `1.0` writes. Stop and effect
retirement do not undo the write.
The field group also discards it: both originals install vtable
`0x008458d0` at `0x005225be`, and its command slot `+0x10`
(`0x005560e0`) only destroys the temporary name and returns. Yaobow
therefore leaves the field EFT clock unscaled, even if an admitted
camera object starts an authored zero-scale task.

The native battle frame multiplies its incoming delta by the stored
scale before invoking the battle update (`0x0053d764..0x0053d778`).
The update passes that same delta to actor callbacks and the combat
EFT group (`0x0057531b..0x0057536e`), so a write takes effect on the
following frame and can delay its own authored restore. Yaobow uses
the sampled scale for combat presentation timers, EFT playback, and
simulation ticks. `H_TY06.1` starts at `0.04` and explicitly restores
`1.0` after its predecessor completes and the scaled delay elapses.
Combat actor skeletal playback uses the same sampled delta.
`0x00575333` reaches the active actor model through `0x0052b6a0`;
the model callback (`0x0052a960`) forwards the delta to both its
model update (`0x006668d0`) and skeletal animation/marker update
(`0x00668280`). A native dispatch probe captured both arguments at
normal, slowed, and zero delta. Alternate action models replace the
updated model pointer (`0x005393bd`). In Yaobow, the scene updates
after the director, so base and alternate combat armatures share the
director's frame-start rate; bones, mirrored sockets, and markers
advance together. World actors and frame-driven props are unchanged.

The separate native `tms`/`rtm` path belongs to combat animation
markers, not EFT `MessageTask`. The battle animation callback
(`0x0053c860`) posts the marker name, and the action subscriber
(`0x00556140`) forwards it to the action's marker virtual method.
The base receiver (`0x00556170`) looks up the marker's descriptor in
the current clip's companion `.amd` (`0x00669290` loads the table;
`0x0066b830` looks up the marker). It then lowercases the name
before matching prefixes. `tms*` requires a matching descriptor
and writes its `scale` string parsed as a float (default `1.0` if
the key is missing, no clamp); `rtm*` writes `1.0` even without a
descriptor. Both write the same battle clock as `SlowMotionTask`.
A native receiver probe with synthetic marker and descriptor records
verified these branches, including uppercase and suffixed markers,
missing descriptors and an unclamped negative value. The probe
substituted string allocation/free, the runtime string comparator,
and the actor-context check; name normalization and property
lookup/conversion ran natively.

The local original `PALActor.cpk` contains 826 markers across 624
AMFs and 181 descriptors across 131 AMDs. Neither table contains
a case-insensitive `tms` or `rtm` prefix. Yaobow does not emulate
this unused marker path for the checked release; its authored
EFT slow-motion path is independent.

`CameraStart` is a permission probability for the effect, not a task
start time. The reader (`0x00628d57..0x00628dd9`) defaults it to 1,
floors negative values at zero, and does not clamp values above 1.
Targeted emulation supplying the lookup result confirmed that it accepts
integer and float inputs. The target-position reader
(`0x00628b37..0x00628be5`) also accepts both types, with zero defaults
and exact `TargetPosX/Y/Z` keys. The typed decoder now follows both
numeric readers. Preparation (`0x00629810`) consumes one
shared CRT draw for every value except exactly 1, even if permission is
zero. The comparison uses `draw * f32(1/32767)` without rounding the
product to a float: a positive probability accepts a sample less than
or equal to that probability. `CameraObject::Start` checks the resulting
flag before saving the scene view or registering for publication.

An embedded effect is prepared during loading (`0x0060f883`), but
its Play adapter (`0x0060fcf2..0x0060fd05`) overwrites the child's camera
permission with the parent effect's result. The child does not get
an independent vote. Native probes verified allow/deny and the CRT
advance; the original `H_TH01.1` asset verifies both outcomes in Yaobow
using fixed seeds. The shipped corpus contains 21 effects with a
root probability of 0.5.

The prepared task-group pointer at child `+8` separates first Play from
replay. A first Play with a prepared group and a duplicate Play while
active both skip the draw. Stop (`0x0060fdb2`) and natural completion
(`0x00629c7e`) tear down the group without drawing. Explicit Play after
Stop prepares synchronously (`0x0060fcc1`), whereas a looping child
prepares on its **next object update** (`0x0060faf9`) and does not advance
the new group on that update. The group counts only tasks already
finished at the start of its poll (`0x005ec0f2`): a finite embedded
child keeps its objects for the tick that finishes the last task,
tears down on the next tick, and prepares on the following tick if
looping. Yaobow now uses this poll for finite embedded groups instead
of a duration estimate. A combat one-shot created with repeat count 1
(`0x00529d55` / `0x0055a79b`) uses the same root manager via
`0x0053dbe0` → `0x0062f430`. A native manager probe observed the last
task update, then child teardown before the object pass, then root
release on the following manager tick. The manager's infinite-repeat
branch (`0x00630e94` / `0x00630ebd`) instead prepares and plays a new
group on that following tick without advancing its tasks yet. A native
probe of the combat wrapper reached the real preparation and CRT draw:
the seed stayed at 1 on teardown and advanced to `0x0029e2c0` on
preparation with `CameraStart=0.5`. Yaobow now follows these boundaries
for finite one-shot and finite looping combat groups. Indefinite tasks
and which combat owners request repeats or stop effects remain separate.
An enclosing effect reset can also
re-prepare the child through its reset virtual (`0x0060f9d4`). Each
preparation applies the child's authored `CameraStart` draw even though
Play subsequently copies the parent's permission. Native callback
execution verified these boundaries with task-group operations stubbed.
A shared-stream regression puts script and world timer draws between
the child lifecycle steps. This does not establish top-level scene,
script VM, and effect manager frame order or native pool allocation
order.

The target cursor `OM03` is a verified owner-managed case. Highlight
setup (`0x0052b3fb` → `0x0062fcf0`) passes repeat count 1, but the
shipped effect's sole Show task has expectation -1. It stays visible
without restarting until deselection stops its handle at actor `+0x35c`
(`0x0052b45b`). An original call-site probe also found that deselection
drains the separate `pick` handle at `+0x354` first; that separate drain
is not implied by the cursor fix. Yaobow now starts `OM03` once as a
nonblocking effect and bypasses the estimated timeout while its owner
holds it.

`OM03` snapshots the actor position at selection, adding the published
world AABB's upper Y and 20 to actor Y (`0x0052b398..0x0052b3fb`).
The bounds use the atomics' first morph-target vertices in clump-local
space (`0x005f8b10`), then transform the local box into world space
(`0x005f8e20`). Upper Y is a coordinate, not a height: a vertical
translation contributes to both the actor position and the bound.
A probe executing `0x0052b396..0x0052b3d5` with model position Y=25
and published upper Y=98.89609 put the cursor at Y=143.89609; Y=-12
and upper Y=22.5 yielded Y=30.5.
Yaobow keeps this snapshot until deselection, including for a fallen
ally selected by a revival command.

The separate `pick` marker also starts once. The `push 1` at
`0x0052b2f6` is consumed by string allocation, not by the actor virtual.
Slot `+0x180` (`0x0052dff0`) passes the repeat count of 1 itself to
attached registration `0x00630170`, which stores it at `0x006303ce`.
Executing the highlight and virtual instructions with allocation and
context leaves stubbed confirmed the `pick` name, count 1 and flag 0.
The shipped root indefinitely plays `pick_1`, which owns three
`StripObject`s. On a target switch the original deselects the old actor
before selecting the new one (`0x0053b7f9`, `0x0053b805`).
The `hook_ef_pos` bind publishes `(actor.x, 2, actor.z)` and actor
rotation at registration (`0x0052e0f9..0x0052e1c7`), and binds the
actor to `T1`. Yaobow snapshots the marker's base position and full
model orientation rather than moving the root with the actor every frame.
For monsters, `0x0052e380` multiplies the model's load-time clump sphere
radius by 0.025 and `0x00629cc0`'s effect-transform path applies that
uniform scale. Party actors use unit scale. Selector exit
(`0x0053b5a0`) deselects the actor and clears its stored target; Yaobow
keeps pointer and keyboard confirmation on the same selected actor and
clears the marker when leaving target selection. Pointer hit geometry
uses atomic triangle intersections (`0x005f9180` → `0x007a4bd0`), not
a fixed cylinder. Yaobow casts through the rendered camera projection
against the loaded clump triangles, with a clump-local bounds precheck.
For overlapping targets, the selector first finds each eligible clump's
frontmost hit atomic (`0x005f9180`), then ranks actors by squared camera
distance to that **atomic's sphere center**, not by ray-hit depth
(`0x0053bda3..0x0053bdca` → `0x005f9540`). The comparison replaces the
winner only on a strictly smaller score; exact ties keep the earlier
candidate. Native instruction probes confirmed both the score for
translated centers and the strict comparison. The projected status label
reports the selection rather than overriding the triangle hit. A missed
ray leaves the stored selection alone (`0x0053b7ac..0x0053b7bd`).
Mouse confirmation reads that selection (`0x0053b4d7`) just as Enter
does (`0x0053be50`); neither requires another triangle intersection.
Yaobow applies this to arena clicks and keeps its separate HUD hit
regions. Frame timing and exact HUD boundaries still need a live
original comparison.

On entry the selector scans its side's roster and takes the first
eligible actor (`0x0053b926..0x0053b95b`). Revive type 5 disables the
selector's actor-state check (`0x0053b810` → `0x005844e0`, which
rejects virtual state 3), rather than running a second pass that prefers
a fallen ally. This selector check is distinct from hit eligibility.
The Conceal policy (`0x00847ee8`) forwards the life-state virtual
(`0x0056ddc0`) but rejects the action query at `0x0056d000`. An
instruction probe with that policy and a stubbed base life state
selected concealed state 0, rejected state 3 with the selector filter
enabled, and rejected the magic action query in both states. Yaobow
therefore allows a living concealed enemy in the explicit selector,
without changing action resolution or AI targetability.
Closing the selector clears the stored actor
(`0x0053b5e3`); reopening does not inherit the previous target.

Arrow navigation sorts by the actor's current position index
(`0x0054aab0` → `0x0052ef60` → `0x0056bed0`). Party insertion and
monster insertion set this index via the actor virtual at `+0x18`
(`0x0053ab64`, `0x0053ab70`, `0x00533355`); actor removal sets it to 6
(`0x0052dc89`). Left/Up advance and Right/Down go backward, with wrap
(`0x005413e6..0x005418ed`). This is separate from the initial roster scan.
Right skips the selector's explicit predicate (`0x00541440..0x00541474`);
the roster iterator itself does not filter (`0x005edce0`, `0x00430610`).
The knockout callback (`0x0057a490`) reaches removal for monsters as
part of replacement/despawn, while an ordinary party knockout with a
surviving ally takes the branch at `0x0057a552` and leaves the knocked-out
member in the active roster at their assigned slot. Thus Right can reach
a fallen ally during normal ally selection, while opening, pointer picks
and the other arrows still use the life-state filter. The other arrows
leave the selection unchanged when their list omits the stored target.
The confirmation subscriber (`0x0057b720`) forwards the stored actor
without repeating the selector predicate. Single-target magic and items
can run their attached skill on that fallen ally (`0x005585d1`,
`0x0055c650`); normal healing (`9118`) rejects Conceal before its MT roll,
then tests for death after the roll (`0x0057fbee`, `0x0057fc17`,
`0x0057fc4d`). Thus a confirmed normal heal is spent without redirecting
or reviving. A single-target revive first runs `9100` with `EAST_E=0` and
then heals. Group magic and items skip fallen actors before running any
attached skill (`0x005584e1`, `0x0055c7e1`), and stunts have their own
life-state check (`0x0055b197`). The shipped revive magic `5002` and
items `3029`–`3031` all use single-ally targeting. Special roster
transitions and live input/HUD timing remain unverified.

Automatic party replacement scans for slot zero only after finding no
living front-line member (`0x0057a552..0x0057a5c9`). Like manual swap
(`0x0057b9dd..0x0057ba0a`), it removes the outgoing actor before entering
the reserve actor in the old formation slot. The active roster erases
the old entry (`0x0053aff0`) and appends the replacement (`0x0053ae30`);
a native instruction probe confirmed both operations. Since opening
the selector scans roster order rather than sorted slots (`0x0053b926`),
the surviving roster entries precede the replacement even when it
occupies slot zero.

On a party wipe, the native scan saves only the fallen actor in slot
zero (`0x0057a595..0x0057a5a5`). If that slot has no actor, it skips the
replacement call (`0x0057a5bd..0x0057a5c4`) rather than using another
slot. The following battle-end check still counts waiting reserve actors
(`0x0057ab9e..0x0057abb2`). When there is a replacement, the callback
removes the fallen actor and calls `enterField` on the distinct
incoming actor before the hit returns (`0x0057a751..0x0057a75a`). Manual
replacement also enters a distinct actor (`0x0057ba01..0x0057ba0a`).
Yaobow keeps each role's combatant ID across swaps, so a captured
target ID does not follow the occupied slot.

Enemy knockout calls the reserve-entry helper synchronously from the
knockout notification (`0x0052bf40` → `0x0057a513` → `0x0057a75a`).
Yaobow promotes the next reserve monster in the defeated actor's slot
before the action resumes, rather than choosing an empty slot at the
end of the action. VIP defeat bypasses promotion. The replaced actor
stays available to presentation through the current event batch for
its final hit. Live timing and rendering still need verification.

Magic `9116` and physical skill `9117` gather splash candidates only
after primary damage (`0x0057f963`, `0x0057fb5b`). The neighbor query
reads the primary actor's current position (`0x0052c96e`), not the
position at action start. Ordinary monster knockout removes the actor
even without a reserve (`0x0057a518..0x0057a520`); full removal sets
position 6 (`0x0052dc85..0x0052dc89`). A native instruction probe found
a candidate in slot 2 from slot 1 and none from position 6. Thus a
lethal primary hit on a removed monster does not splash into its old
formation neighbors. A knocked-out party member who stays in formation
can still be the splash origin. Both callbacks skip concealed splash
recipients before applying damage (`0x0057f995..0x0057f9ae`,
`0x0057fb81..0x0057fb9a`).

Both damage skills compare the unrounded x87 probability sample to
the authored threshold. The primary check admits equality
(`0x0057f883`, `0x0057fa92`); the post-hit splash check requires
strictly less (`0x0057f901`, `0x0057fb1f`). A successful primary
damage path still draws for splash when its authored chance is zero,
as it is in 81 of 84 shipped `9116` rows and 51 of 52 shipped `9117`
rows. A native instruction probe checked both branches for exact
zero and samples on either side of the rounded threshold.

Group basic attacks, magic, stunts, and items walk the live active
roster (`0x00556fdd`, `0x005584b3`, `0x0055b0fc`, `0x0055c7b8`).
The cursor reads the actor at its current vector position
(`0x005edce0`) and advances after the hit (`0x00430610`). In a native
probe starting at `[A, B, C]`, removing `A` after its hit visited
`A, C`; appending reserve `R` before advancing visited `A, C, R`.
The original skips the actor shifted into the cursor's current
position; it does not resume from a pre-action list of target IDs.

The original HP damage, HP recovery and MP recovery numbers share a
0.5-second opaque hold and a linear fade to zero at 1.5 seconds
(`0x0053fb5f`, `0x0053fc8e`, `0x0053fdc7` → `0x004c2370`).
Executing the original update at `0x004c2390` yielded alpha 0.75 at
0.75 seconds, 0.5 at 1 second, and zero at expiry. Yaobow applies the
same curve to bitmap digits and fallback text; item counts stay opaque.

The combat resource listener (`0x0053fa50`, registered for both
resource-change messages at `0x0053f244` and `0x0053f26b`) queues the
HP damage number on the actor. The counter notification separately
queues the `fangji` sprite (`0x0053fe50..0x0053ff34`); it does not
queue a damage number. The joint notification records the participants
(`0x0054c250`) and its continuation starts a QuickAttack
(`0x0054c2f0..0x0054c311`), not another hit or numeric popup. Yaobow
uses the partner's physical attack event for both clip and impact.
The ordinary physical hit and its reflect are separate HP adjustments
(`0x005571ef`, `0x00557223`); a protection/block hit similarly adjusts
the protector's HP at `0x00557440`. The resource listener creates one
number per HP-loss notification and inserts it in the actor's queue
(`0x0053fc48..0x0053fce2`). Yaobow presents primary and reflected HP
losses as separate numbers at the same owned strike marker. If the
reflect defeats the attacker, its defeat pose starts after the impact
instead of canceling the strike animation before the callback.
If `EAST_F` intercepts lethal damage (`0x0052eab2`), its recovery number
follows the damage number on the same impact; independent HP changes
retain their own presentation timing.

The actor's number queue (`0x0052aca3` → `0x004c2590`) uses a
0.2-second motion interval. Inserting a number behind an existing
popup sets its delay to `0.2 - tail active age` (`0x004c2960`).
A popup whose delay is positive at the start of a tick spends the
whole tick on that delay, with no carryover into motion or fade
(`0x004c29e0`). It is still drawn at age zero. The tail's own delay
doesn't accumulate into the next popup's delay: in a native probe,
two numbers inserted behind a fresh popup began moving together,
while the first number on another actor advanced immediately.

The numeric origin is captured in screen space at creation, not
reprojected each draw. The original adds 80 world units to the
actor's Y (`0x0052dcf3`, constant `0x00845ccc`), projects through
the current camera, and stores the logical canvas coordinates
(`0x004c1e10`). Each active update raises the number by 80 units
per second in the 600-unit-high UI canvas (`0x004c245e`,
`0x004111f6..0x00411202`). An instruction probe confirmed the
creation offset and a 20-unit rise over a 0.25-second update.
The same callback also pulses both axes from scale 1, adding
5 per second until the outbound timer is strictly greater than
0.1 seconds, then subtracting 5 per second while its signed
return clock has advanced less than 0.1 seconds (`0x004270a0`).
Neither leg clamps the size or splits the threshold-crossing
tick. In a native probe, updates of 0.09, 0.02, 0.08 and 0.09
seconds produced scales 1.45, 1.55, 1.15 and 0.70, and later
ticks retained 0.70. Delayed numbers don't pulse until active. With
RenderWare's runtime precision initialized, both original builds keep
growing when the outbound sum rounds to exactly 0.1. From phase 0.025,
delta bits `0x3d99999a` leave phase at `0x3dcccccd`, while
`0x3d99999b` starts the return. The scale step also rounds before
addition or subtraction: from 1.45 with delta `0x3ca3d6ba`, the two
legs publish scale bits `0x3fc66660` and `0x3facccd4`, respectively.

The four shipped popup fonts use 19x25 cells at 800x600, including
the sign. The original CEGUI mapping defaults omitted
`HorzAdvance` to image width plus X offset (zero for these glyphs;
`CEGUIBase.dll` RVA `0x000b9874`), so the cells don't overlap.
The draw routine subtracts half the text extent and half the font
height from the saved center (`0x004c2099`, `0x004c2160`).
Yaobow centers the scaled signed number without adding a synthetic
critical/block text prefix.

Miss, immunity and counter calligraphy use `zi0` sprites `luokong`,
`mianyi` and `fangji`. They snapshot the same actor projection but
insert directly in the actor queue without the numeric delay
(`0x0053f67b`, `0x0053f8df`, `0x0053ff1f`). They retain the
constructor's 1 logical unit/second rise and unit scale (`0x004c243e`),
hold opaque for one second, and fade to zero at two seconds. The
native sprite draw centered the shipped 86x54 rectangle at
`(400, 300)` as `(357, 273)..(443, 327)` in the instruction probe.
Pixel quantization at other viewport sizes and live camera framing
remain open.

An ordinary physical attack does not request a procedural close-up.
The `Z03` attack-message path (`0x005574b0` → `0x00556f20`)
plays the impact audio and resolves the hit. Its `ae_physical_attack`
notification has a no-op battle-event subscriber (`0x0053f0c4`
→ `0x0057a850`) and a settlement counter (`0x00573870`).
Executing the world manager registration routine (`0x0053c2a0`)
found no ordinary-attack subscription. The same manager subscribes
protection, critical and block events: protector `CA46` has a real
CameraObject, while the shipped `EFF3` and `EFF4` roots have no
CameraObject or camera start/stop tasks. Yaobow no longer overlays
an automatic melee close-up, and keeps the separate authored
protection camera. At joint-attack confirmation, `select_join_atk`
(`0x0054c2a0`) hides the response hint, records the participants,
queues QuickAttack with the joint flag, and emits `ae_joint_attack`.
The original continuation was executed with task allocation and
notification boundaries stubbed; it made no camera request.
The QuickAttack start path creates the physical strike
(`0x005645b0`), and the joint event's subscribers are a no-op and
the settlement counter (`0x0057a850`, `0x00573a70`). Yaobow retains
its joint UI hint, but the summary adds no lunges, sounds, or impact
effects of its own.
The spell and stunt event subscriptions reference banner handlers
(`0x0053f900`, `0x0053f9e0`) and settlement counters
(`0x00573910`, `0x005738c0`), not the camera manager. With UI calls
stubbed, both banner handlers hid the old hint and showed the action
name at `(0.5, 0.15)` for two seconds. Magic and stunt action tasks
(`0x00558980`, `0x0055b520`) share the animation/effect message
path (`0x00556690`, `0x00555df0`); the `ef1` handler loads the named
EFT (`0x005562f9`). Yaobow preserves authored camera and wobble tasks
without adding a cut or shake simply because a cast started.

The default ground tracks CA9–CA11 contain a `CameraObject` and
show/start tasks, but no position, rotation, or wobble timeline.
The native camera update (`0x00607020`) publishes the resulting
frame without reading frame delta. Yaobow holds the overview eye
steady rather than adding a sinusoidal idle drift.

In `combat_prepare` (`0x0053c920`), the ground EFT is chosen before
the intro. An unconfigured ground track uses CRT `rand() % 3`
(`0x0053ca08`), then a normal encounter with no intro override draws
again for CA3–CA5 (`0x0053ccb3`). Sneak and ambush select CA1/CA2
before the intro override check and do not roll for an intro.
Executing the original selection with string and EFT boundary calls
stubbed gave CA11 then CA5 with seed 1 and no overrides; assigning
both overrides left the seed unchanged. The two configuration names
go to distinct EFT loader calls, not to the field `.cam` loader.
The ground call uses the immediate prepare/play path (`0x0062fcf0`,
`0x00629810`, `0x00629880`). The shipped CA9–CA14 ground cameras use
indefinite show/start clocks; CA50 also runs 120-second Position and
Revolute tasks. `M15.csb` function `func2003` passes CA49 to
`giConfigCombatCamera` and CA50 to `giConfigCombatGroundCamera`.
Yaobow queues the ground effect before the intro, leaves it running
underneath later camera shots, and does not let the ground effect
delay combat input.

Command cameras CA15–CA18 start once (`0x0053ce68`, `0x0053ce8d`,
`0x0053ceb2`, `0x0053ced7`) and are stored in the control handle at
`+0x188`. Both command takeover and close stop the old handle with
argument 1 (`0x0053ce2b`, `0x0053d06b`). All four assets have indefinite
camera-start and show tasks after their 11–15-second motion. Yaobow
keeps the camera registered until the command owner switches or closes,
without pausing ATB or falling back to the ground after 12 seconds.

For ordinary victory, `combat_over` result 1 registers CA47 once
(`0x0053cdbf..0x0053cddd`). CA47's indefinite Track task loops on a
20-second clock; its nonblocking camera stays registered through settlement
until battle-group release. Separately, the `combat_prize` subscriber
(`0x005423cd..0x005423e5` → `0x005450c0` → `0x00546850`) queues
`WinAction` for eligible joined roles (`0x00546fc0..0x00547026`).
After prize calculation, each admitted action uses one combat MT draw
(`0x005656dd` → `0x00407400`): the wide comparison of
`(draw % 1000) * 0.001f32` against 0.5 selects Z15 when greater, Z14
otherwise. Yaobow consumes the roll before looking up the actor's clip,
including when the host is missing that clip.

The `summon` subscriber (`0x0057a360`) requests a monster insertion
for each requested reinforcement; it does not operate the camera.
When a monster enters the stage, `me_join_stage` (`0x0053d3a0`)
starts `EFF7` at its world position. Executing both callbacks with
insertion and EFT boundaries stubbed confirmed those calls. Shipped
`EFF7` plays `WE223.wav` and has no camera tasks. Yaobow keeps that
entry effect rather than forcing a separate summon zoom.

Deselection detaches `pick` at its last world frame (`0x00639b60`).
The root destroys its tasks, recursively drains `pick_1`, and immediately
relinquishes the selection handle. The strip trail tasks lose their
afterimages on teardown; the source strips retain their pose and fade for
the 0.8-second manager tail. The native strip callbacks (`0x00617d00`,
`0x00618c80`) turned alpha 100 into 87, 74, and 0 over updates of 0.1,
0.1, and 0.6 seconds without changing RGB. The manager polls the stored
countdown before updating objects (`0x006312a0`), allowing the final object
tick before releasing on the next poll. Yaobow now lets the detached
marker tail coexist with a replacement rather than stopping it abruptly.

Actor status attachments (`Skill.EF` / `BIND`) likewise use a single
manager repeat. `cbActor::addStateEffect` (`0x0052e450`) removes the old
attachment keyed by status ID, then calls actor slot `+0x180`; removal
hard-stops the stored handle with argument 0 (`0x0052e64b`). A native
call-site probe with context and map lookup stubbed confirmed replacement
before registration, repeat 1 and flag 0, and a hard stop on removal.
Both local builds pass `Skill+0x44` unchanged through that actor slot
to the manager (`0x0052e484..0x0052e48f`, `0x0052e031..0x0052e05d`).
Combat preserves whitespace in status effect names on snapshot sync,
immediate application, and application deferred to a cast impact.
The same native adapter compares the raw bind name against its special
hooks (`0x0052e08b..0x0052e0f3`) and forwards the raw name for a socket
lookup (`0x0052e2a8..0x0052e2cb`). Combat does not turn a padded hook
name into a match for the unpadded special hook or socket.
In the owned database, the three resolved status EFTs (`H_B19_X03.1`,
`H_TM03.2`, and `H_TM05.3`) all have an indefinite root task. `H_TM05.3`
also plays the entry cue `WE160.wav`. Yaobow now leaves these roots with
the status owner rather than restarting their tasks on an estimated
timer and replaying entry cues.

The embedded chains also have no independent retirement timer. The
`EffectObject` update (`0x0060fab0`) advances a live child through
`0x00629c50`; only when the task runtime is gone does the wrapper
reprepare a loop or clear its active flags for a one-shot. A native
instruction probe executed the wrapper, task group and base completion
predicate with task callbacks and teardown substituted. Four 64-second
updates left a negative-expectation task active. A finite control finished
its task on the first update, dropped its task runtime on the second,
and deactivated the one-shot wrapper on the third. Yaobow no longer
expires or restarts an indefinite child at its estimated duration. The
three shipped status assets each retain an indefinite descendant beyond
its estimate in a 16-second playback regression, then release their root
on owner stop. This does not change estimated retirement for root effects
whose original combat owner has not been mapped.

A successful same-ID refresh is a new attachment, not an ordinary tick.
For ungrouped timed states the original clears the old matching row
(`0x00588b64..0x00588ba0`), installs the new row, then invokes
`onAddState` (`0x0058851f`). A native probe with modifier/presentation
callbacks stubbed confirmed that a same-ID application clears the old
row before the add callback, while an unrelated ID leaves it in place.
Yaobow now delivers exact skill IDs on removal and applies attachment
operations in event order, even when multiple operations collapse to
one final status snapshot. An apply-then-dispel in one batch prepares
and stops the attachment without ticking it. A rejected application
does not touch the previous attachment.

An unresolved EFT is not a prepared attachment: the name lookup exits
before `0x00629810` and the actor inserts only a valid handle
(`0x0052e4a1..0x0052e4a8`). Trying shipped skill `7446` leaves the
shared CRT state unchanged. The three resolved asset trees all use
`CameraStart = 1` (authored or default), so camera preparation does not
draw. Their nested standard-particle objects reseed on construction
(`0x00611cc3` → `0x00643f70`, seed at `0x0064420b`).
Hard stop returns the root to the named cache
(`0x00639af3..0x00639b23` → `0x0062c3d1..0x0062c452`); a cache hit
reuses the existing object tree (`0x0062c0d3..0x0062c120`), and
particle preparation resets the existing emitter (`0x00613370` →
`0x00644830`). In the native instruction probe the constructor replaced
CRT state 99 with the fixed clock value 41, while reset cleared active
emitter state and left CRT state at 99.

Yaobow records released combat roots by effect name and skips
nested constructor reseeds when reacquiring one. Scene draw resources
are rebuilt from the definition; cached clump color bytes now travel
with each released root, including nested clumps. The shipped `H_TM05.3`
fixture checks
that a cold start and an overlapping instance reseed, that a refresh
reuses a released root without reseeding, and that its entry cue still
plays again. Native effect manager initialization and reset set the
released-root threshold to 32 (`0x0063593d`, `0x006358e5`). Returning a
root increments its name's cumulative release count (`0x0062c690`);
acquiring a cached root does not reset that count. At 32 released roots,
the cache evicts one from the least-frequently released name, taking the
last name in tree order on a tie (`0x0062c7c0..0x0062c929`). The same
manager cache receives roots after normal completion (`0x006310b0`),
hard stop (`0x00639b23`), and expired detach tails (`0x006312e3`).
When multiple roots retire in one frame, the manager visits the
attached tree in ascending root ID (assigned at registration), then
processes detached expiry (`0x0062f451`, `0x0062f462`). Yaobow returns
the attached roots to the shared cache in that order, so concurrent
same-name completions do not swap their retained state on the next
acquisition. Expired detached roots are returned before embedded task
groups (`0x0062f473`) and the remaining object pass (`0x0062f484`).
The regression observes the returned tail from an embedded sound task
in the same frame. Within the detached phase the original keys its tree by
root pointer (`0x00639c58..0x00639c61`); no allocator-order parity is
claimed.
The same group update ticks all attached root task groups
(`0x00630fc8` → `0x00629c50`) before its registered object passes
(`0x0062f473`, `0x0062f484`, `0x0062f495`). Combat now keeps these
phases separate. An earlier root's visible, full particle emitter
still consumes a gap draw, but it no longer takes the draw for a later
root's Scale task. From CRT seed 1 the task takes 41 and the emitter
takes 18467. This checks top-level root task versus regular particle
update ordering. An embedded `EffectObject` is polled separately:
the wrapper tree at group `+0xd4` calls its Update virtual
(`0x0062f473` → `0x00631650` → `0x0060fab0`), which advances the
child task group through `0x0060fbef` → `0x00629c50`. This pass is
before the standard particle class list (`0x0062f484` →
`0x00631540`). Combat therefore polls nested tasks before regular
object updates as well; the same two-root regression checks a nested
Scale task against the earlier emitter. The wrapper tree compares
pointer keys (`0x00632b8f..0x00632b96`). Its scan computes the
successor after the virtual update (`0x0063168b..0x006316c6`).
In both builds, inserting wrappers before and after the current key
inside that callback visited only the later insertion on the same scan;
both were visited on the next scan. A prepared but inactive wrapper
also cannot be revisited after its key has passed. Yaobow's recursive
nested update instead visits the parent before its children. The
stock `EFF15` intermediate group starts nine staggered child wrappers;
the first update of an armed child can depend on its position relative
to the intermediate wrapper, not on the authored order. The native
allocation order for this stock case has not been measured. This
timing does not make caster-side `EFF15` an item-completion gate.
Standard particle objects
append to the manager class list (`0x0062f776` → `0x00632aa0`).
Combat preserves that order for regular simulation independently of
draw resources. An earlier nested emitter that stops and prepares
again falls behind an already-registered later root; meshless emitters
and still-active drain tails use the same pass. Preparation prerolls
remain in their existing phase. A regression with two meshless
emitters checks that replay preparation takes CRT sample 41 and the
later root and nested emitter then take 18467 and 6334, respectively.
This does not establish the order for other classes.
Field (`0x005199a8` → `0x005228a0`) and battle
(`0x00575369` or `0x005753a9` → `0x0053dbe0`) invoke the same update
routine for their respective groups. The battle sites are mutually
exclusive branches and both pass the same group at battle `+0x1a8`.
Both skip that update when `0x005746d0` reads a nonzero byte at `+0x204`.
Ordinary settlement (phase 6) still ticks the battle group. On close,
phase 7 dispatches through `0x005752d7` to cleanup and `close_system`;
it never enters the EFT updater, and `0x00575490` does not draw the
battle group for phase 7. Yaobow likewise skips its presentation tick
when settlement has already been dismissed. The `H_190` fixture checks
that a due root can retire during settlement but remains group-owned
after dismissal until the close update. That update releases the
battle group before publishing the result to the adventure session.
After a game-ending defeat, the application battle update
(`0x0058a0c0`) observes phase 7 and result 0 (`0x0058a106..0x0058a127`,
`0x0058a1c4..0x0058a202`) and switches to `CombatOver` (state 7).
The new state draws the Game Over image with remaining-time alpha and
switches to state 0 when its five-second timer reaches zero
(`0x0058a4d0`, `0x0058a520`, `0x0058a590` in both builds); those
handlers have no confirmation check. Yaobow releases the battle
group and arena and publishes the result before the fade. Neither
the field nor the battle director advances battle EFT during it, and
the adventure director only resumes to hand off to the title at expiry.

The battle startup callback (`0x0058a370`) selects `MainCamera` and
sets that byte when called with mode 1; the ordinary `CombatCamera`
branch clears it (`0x00574998..0x005749a5`). This is the Automatic Battle
setting, not autosave or the Quick Combat toggle. `BtnAuto1..3`
(`0x00481680`) feed the choice at `0x00589f82..0x0058a04d`: On calls
mode 1, Off calls mode 2, and Ask leaves the battle phase at zero and
opens `GameString[110]` (the Automatic Battle confirmation) with
`0x0058a370` as its callback and the authored position `(0.4, 0.4)`
(`0x00589fd1..0x00589fd9`). The message-box constructor assigns
`BtYes = 1` (`0x004a9e01`) and `BtNo = 2` (`0x004a9f2a`);
`0x004aa6e0` forwards that button ID to the callback. A separate startup
override at battle `+0x1f5` selects mode 2 before consulting the setting.
In both binaries, `giConfigCombatParam` registers `0x005d3410`
(`0x0046164c`), which sets this override to one independently of its
`must_win` argument (`0x005d3505` → `0x0057890a`). The default staged
config clears it (`0x00578b33`). An explicit `giConfigCombatParam` is
therefore distinct from a `giStartCombat` with default parameters.

While Ask is waiting, phase zero uses the adventure scene render path
even before mode 1 is selected (`0x0058a075..0x0058a093`). The scene
render submits the field EFT group; the battle renderer takes its
UI-only branch (`0x005754fc`). The combat-state tick skips both EFT
updates: the battle phase dispatch falls through for zero, and this
state ticks UI rather than the adventure scene (`0x0058a0c0`).
The prompt therefore draws frozen field EFT, not a live adventure
scene or a pre-rendered battle backdrop.

Automatic entry renders the adventure scene (`0x0058a067..0x0058a0b4`),
but the combat-state tick at `0x0058a0c0` still calls the battle
simulation and UI; it does not call the ordinary adventure scene tick.
Rendering the adventure scene is not evidence that the field GOB or EFT
clock advances. Both originals select `QuickAttack` rather than
`CheckProtect` at `0x00565c0b`, and the same flag returns Fourth grade
before the ordinary score thresholds (`0x00573800..0x00573819`).
`QuickAttack` still checks for a protector inline (`0x005645c1` →
`0x00562e90`) and passes the interception flag to the physical strike
at `0x0056464d`. Unlike ordinary Protect, this path substitutes the
protector as the **source**, not the recipient (`0x005645d2`,
`0x00564644..0x00564647`). The original target receives the forced
one-HP block (`0x005570aa` → `0x00557410`). A group-targeting
protector uses its own targeting mode, so the strike visits the
original target's team and the block skips the protector itself
(`0x00556fa8..0x00557012`, `0x00557423`). Both binaries agree. After
dispatching the action, the role and monster readiness callbacks
reset the original ready actor's bar (`0x0057b5c1..0x0057b5d2` and
`0x0057b68b..0x0057b69e` call rail slot `+0xc`, `0x005293f0`).
Yaobow consumes that gauge before the strike scan without consuming
the substituted protector's gauge.

The automatic attack is not a single synchronous damage call. Its
constructor installs `QuickAttack` (`0x008469a0`); the start hook
creates the physical strike at `0x005645b0..0x0056465b`. If Protect
returns a substitute, the hook also writes it back to action field
`+0x2c`, so the continuation reads the same actor as the strike.
The bare `cbAttackEffect` uses vtable `0x008466e4` and enters the
physical hit directly (`0x00556f10` → `0x00556f20`). It does not fire
`ESTT_ON_ATTACK` (14), which is a separate callback in the ordinary
attack task (`0x008469f4` → `0x00557550`). The post-hit triggers in
the shared strike still run.
Its group-target loop checks each recipient and continues to the next
roster entry after the hit (`0x00556ff9..0x0055702b`). It does not stop
mid-scan when reflection leaves the source Dying; the source's
`QuickDead` is selected by the later action continuation.
The roster comes from the original recipient's team (`0x00556fd0..0x00556fdd`),
even for a same-team attack. Yaobow retains that team across child scans
and repeats rather than inferring it from the source if the recipient leaves.
The continuation (`0x00564670`) checks for battle phases 2–5 before
selecting the next task. If the actor in `+0x2c` is Dying (state 3,
`0x005844c0`), it returns `QuickDead` with `EndAction` as its
successor (`0x005646b3..0x005646da`). Otherwise it can consume one
unit of actor field 3 and construct another `QuickAttack`
(`0x005646f2..0x005647d0`). The successor copies the original target
pointer unchanged (`0x0056472b`, `0x005647bf`). A single-target combo
does not redirect to a reserve that replaces its defeated recipient.
Without a repeat, the continuation creates `cbQuickEnd`
(`0x005647d5..0x005648a5`). `cbQuickEnd` notifies the actor through
`+0x1e0` and returns no successor; it does not dispatch the stage-wide
`quick_end` event below.

The action scheduler first scans existing child groups
(`0x00562d20..0x00562d55`), then removes completed actions and inserts
their successors (`0x00562d55..0x00562dd6`). Insertion runs the action's
start hook inline (`0x00562cb2..0x00562cbc`). The child scan has already
passed when a successor is inserted, so its children cannot run in that
scan. Within a group, starting a child and updating a running child
are separate branches (`0x005ec0da..0x005ec154`).

`QuickDead` enters Dying and appends `FireEventTask` followed by
`ShowWoundedTask` (`0x0056a9b0..0x0056aa84`). `FireEventTask` forwards
event slot `0x2b`, the actor, and `3.0` to event dispatch
(`0x00556a60` → `0x0057c110`); `3.0` is an event argument, not a
delay on the `QuickDead` child group. `ShowWoundedTask` invokes actor
`+0x220` (`0x00557f40`), which sets Dead and notifies listeners
(`0x0052bef0..0x0052bf55`). The `EndAction` start hook calls actor
`+0x1e0` and can enqueue `QuickDead` itself if the actor is Dying
(`0x005655b0..0x005655dd`). The physical strike factory installs
`cbAttackEffect` (`0x00564ce0` → `0x00556ef0`), whose child start hook
applies damage (`0x00556f10` → `0x00556f20`). Yaobow now chooses the
protector at action start, then runs the strike on the next action
scan without starting arena presentation. For a strike that knocks
no one out and leaves combat ongoing, the child retires on the following
scan and the actor's turn completes on the next one, when the rail can
choose again (`0x005ec0ef..0x005ec129`, `0x00562d55..0x00562dc4`).
If the actor has a combo count, that continuation consumes one count
and starts another strike instead; the repeated impact waits for the
next child scan. Automatic Battle does not run the normal joint-check
child (`0x005642f8` → `0x00564340`) or the `EndAttack` counter check
(`0x005643e6`). Equipment and innate damage reactions still run in
`cbAttackEffect`.

The strike's defender reaction is not a direct `QuickDead` enqueue.
Both normal and critical damage paths call the wounded-action factory
(`0x00557283` and `0x005573d3` → `0x00566ff0`). In automatic mode it
constructs `QuickWounded` (`0x00846c08`) and the strike inserts it in
the action list during the child scan (`0x00565bb0` → `0x00562bc0`).
`QuickWounded` has no start work and its continuation reads the
defender's state (`0x0056ad60`): only Dying (3) advances to `QuickDead`.
That `QuickDead` is inserted in the successor pass, so its children
do not start in the scan that spawned the successor. This is separate
from the attacker's Dying branch in `QuickAttack` itself. The global
`quick_end` handler bypasses both death actions: after clearing the
action list, it subtracts HP and invokes actor `+0x220` directly
(`0x0057aa76..0x0057aae5`) before emitting victory (`0x0057aafd`).
Blocked hits use a separate `QuickFendOff` action (`0x0055744f` →
`0x005673f0`), with the same Dying-to-`QuickDead` continuation
(`0x005684e0`). Yaobow publishes direct strike HP loss immediately
but defers the defeat notification, reserve entry and settlement.
The first `QuickDead` child starts and retires on separate scans; the
second needs positive elapsed time past that retirement (`0x005ebed4`
→ `0x005ebec9`). Timeout can still interrupt those scans.

The attacker's Dying route is separate: melee reflection writes HP
inside `cbAttackEffect` (`0x0055720e..0x00557226` /
`0x0055735e..0x00557376`), but `QuickAttack` checks its own actor's
state before checking for another combo hit (`0x005646b3..0x005646f2`).
That continuation returns `QuickDead` with a `QuickEnd` successor
(`0x00566cc0`, vtable `0x00846bb4`; `0x00567a60`, vtable
`0x00846c94`). Yaobow starts the reflected knockout's death children
at this continuation rather than on the strike scan.

Round-start deaths have their own entry into `QuickDead`.
After periodic status effects, bout triggers and status expiration,
`onRoundStart` checks Dying and queues the death action
(`0x0052b60a..0x0052b648`). Player and monster readiness both skip
their command notification in that case (`0x005379ef..0x00537a05`,
`0x00530c6f..0x00530c83`). Yaobow defers the ready actor's knockout
for this path as well, including Air Poison when HP equals its drain.
The normal and critical physical hit branches run the post-hit skill
triggers before checking the defender's final HP for `QuickWounded`
(`0x00557234..0x00557289`, `0x00557384..0x005573d9`). Dispatch checks
the skill's trigger type, not the owner's HP (`0x005888b0` →
`0x00587ff0`), so a lethal physical hit does not suppress retaliation.
If retaliation leaves the strike source Dying, `QuickAttack` takes its separate
`QuickDead` continuation. Yaobow defers lethal HP changes from those
post-hit triggers for either participant; the defender can publish
first even if the source's HP reached zero first. Scripted HP changes
outside the strike and other trigger routes keep their existing resolver.

The battle tick accumulates elapsed time in phases 2–5. In automatic
entry, at 20 seconds or later it consumes a combat MT draw
(`0x00407400`, not EFT CRT). A sample below 0.5 after
`(draw % 1000) * 0.001` emits `quick_end`. For the other branch,
`0x0053ac50` iterates the roster populated by `re_join_stage`
(`0x0053ae30`) and pruned by `re_leave_stage` (`0x0053aff0`).
The timeout tests the raw roster length and invokes slot `+0x214`
on the first entry without a second random draw or an actor-state
filter; an empty roster falls back to `quick_end`
(`0x005751cc..0x005752be`). In both dumps the actor vtables at
`0x00845d00` and `0x00846008` map that slot to `0x0052be30`.
It sets actor state 6 (Fled), emits `ae_fleed` with the actor, and
calls its controller. This bypasses the normal flee attempt and
failure event. The stage listener (`0x00579887` → `0x0057a990`)
handles that event: an actor with kind 1 emits `combat_over(2)`;
for other kinds it checks the remaining teammates (`0x0057ab50`)
and can emit `combat_over(1)`. It does not unconditionally finish
the whole battle when the timer selects a fleeing actor.
The timer runs before phase dispatch. The dispatch reads the current
phase again at `0x005752c0`; the active-phase branch runs the action
scheduler at `0x0057532c..0x00575333`
(`0x00529790` → `0x00562d20`). Thus a timer-driven phase change is
visible before dispatch, not after one last active-phase action scan.
After the action scheduler, the automatic action rail (`0x00527a90` →
`0x00527ad0`) advances in 20 ms quanta until it can select one
ready actor, instead of passing the frame delta to the ordinary rail.
If several bars are full on that quantum, the native max scan
compares fill rates, not gauge values (`0x00527cb0..0x00527cfe` calls
the rail entry's slot 0, `0x0052b4a0`, which returns 64 divided by
the actor's fill duration). Only equal rates keep the first entry.
Yaobow jumps to the first such quantum using the combatant list as
rail order; the 20-second timeout still uses frame time.

Automatic magic and stunts have their own action factories (`QuickCastMagic`
at `0x00565e05`, `QuickStunt` at `0x00566155`). Their start hooks queue a
single bare effect child (`0x005652a0`, `0x00569810`). That child pays the
cost and applies the impact (`0x005583d0` → `0x005583f0`/`0x00558420`,
`0x0055b010` → `0x0055b030`/`0x0055b070`). Yaobow runs those impacts
on the next action scan without entering the arena animation/EFT
pipeline. The child retires before the action releases the rail.
The native continuation publishes knocked-out targets directly after
retirement (`0x005653aa..0x005653ed`, `0x0056991a..0x0056995d`),
but takes `QuickDead` first if the caster is Dying (`0x0056536d`,
`0x005698dd`). This branch attaches QuickEnd instead of revisiting the
target sweep (`0x00565381..0x005653a9`, `0x005698f1..0x00569919`).
QuickEnd releases the caster's action hold (`0x005655b0`) but does not
publish the targets. If the caster's side is exhausted when QuickDead
publishes, the death listener checks that team (`0x0057ab50`) and emits
the result for the caster's side (`0x0057a63a..0x0057a670`). Thus a
terminal same-impact mutual knockout publishes only the caster's death;
a last player caster loses and a last enemy caster gives victory.
If the caster's death does not end the battle, the target remains
Dying in its joined roster without holding the action rail. QuickEnd
does not publish it. A later magic, stunt, or item continuation with
a living caster sweeps its selected target's team, including Dying
actors left by earlier actions, and attributes the knockout to the
caster performing that sweep. Reserves enter from death publication,
not merely because HP reached zero. The ready callbacks clear the
selected gauge without dispatch if the opposing iterator only finds
Dying actors (`0x0057b511`, `0x0057b671` → `0x0052b120`). The timeout's
stage-level `quick_end` instead walks the joined enemy roster and
publishes its remaining knockouts directly (`0x0057aabc..0x0057aaf9`).
It passes each victim as its own source (`0x0057aadc..0x0057aadf`);
the knockout callback copies that argument into `ae_become_dead`
(`0x0052bf24..0x0052bf40`). Yaobow preserves the source in the event
without giving the monster role kill credit. The native prize
subscriber counts the death but only grants a role's kill credit to
source type 1 with a valid role index (`0x005739b0..0x005739fb`).

`QuickUseProperty` starts a bare `UsePropertyTask` child
(`0x00569fe0` → `0x0055c580`). It polls its returned `EFF14` handle
(`0x0055c590` → `0x006392e0`), but Automatic Battle cannot register
that handle. Actor binding uses the combat group at stage `+0x1a8`
(`0x0052e04f..0x0052e05d`), not the adventure group. Both original
dumps bypass that group's initialization (`0x00574cab` skips
`0x00574cd6`) and updates (`0x0057535a`, `0x0057539a`) in Automatic
Battle. Its initialized byte starts clear (`0x0062e8e1`), so registration
returns the invalid handle before loading the effect (`0x00630198..0x006301c7`).
Without a target clump the bind helper returns the same sentinel even
earlier (`0x0052e018..0x0052e02c`). Yaobow spends the item on the child
impact scan, retires the child without an effect wait, then publishes
knockouts on the parent continuation. A concealed anchor still consumes
the item without applying its skill; no field or arena EFT is started.

The `quick_end` event is wired to `0x0057aa30`
(`0x005798e8..0x00579909`), which clears the action pipeline and defeats
remaining enemies while in active phases. Thus automatic entry uses the
native QuickEnd handler without being the same entry point as Yaobow's
manual Quick Combat command. The automatic `combat_over` listener
enters phase 6 and takes a distinct result-1 settlement branch; other
results schedule `0x005756b0` (`0x00579ddd..0x00579e4a`). That callback
restores roster state, sets phase 7 and the result (`0x00574920`),
runs cleanup, and emits `close_system`.
Both result-1 branches build the settlement packet and call `0x00575970`
(Automatic `0x00579c34..0x00579d25`, ordinary `0x00579e54..0x00579f52`).
The wrapper forwards the stage and packet to `0x00575990`, which jumps
outside the usable sections in both dumps. This proves a shared entry
point, not matching layout or confirmation policy. Yaobow keeps the
frozen field backdrop and Fourth-grade settlement until confirmation.

Ordinary result 0 creates the `zi0` / `zhangdoushibai` defeat banner
(`0x00579fc8..0x0057a13a`) and schedules the common close callback at
four seconds (`0x0057a12b..0x0057a135`). The caller sets the reference
center to `(400, 280)` (`0x0057a01c..0x0057a028`); the sprite draw uses
half the atlas dimensions around that center (`0x004c20e8..0x004c2134`).
The shipped 151×465 image therefore spans `(324.5, 47.5)` to
`(475.5, 512.5)` in the 800×600 reference viewport. The banner is initially opaque
(`0x004c1b74`). Its own two-second delay (`0x0057a010`, `0x004c2400`)
freezes the age until the countdown goes negative, then forwards the
entire crossing frame's delta. At banner age one it starts a linear
fade, reaching zero at age two (`0x00579ffd..0x0057a017`, `0x004c2390`).
The stage dispatches the close timer before its group update
(`0x0057538c`); expiry includes equality (`0x005ec548..0x005ec570`).
Yaobow does not accept confirmation or the victory auto-dismiss policy
for this banner and closes the battle EFT group without another live
tick at expiry. Automatic non-victory bypasses this banner. The separate
five-second `CombatOver` state (`0x0058a4d0`) follows battle close
and is not part of this timer.

Yaobow applies the setting at story-to-battle handoff. Ask leaves the
field scene active before either choice starts combat; an explicit
`giConfigCombatParam` skips the prompt and takes ordinary entry.
Ask and Automatic Battle run the frozen field draw path, while only
ordinary entry pushes an arena and starts timed presentation actions.
Both confirmed entry modes play `WA14.wav`: the stage start event
(`0x0057505f..0x00575087`) reaches the audio callback
(`0x00578d30` → `0x00578e40`), where Automatic Battle skips only combat
BGM selection, not the cue (`0x00578e64..0x00578eb9`). Ask does not play
it while the choice is pending. Yaobow leaves the field track playing
during Ask and active Automatic Battle. Ordinary entry pauses it for
the arena, and an Automatic Battle ending track pauses it only when
that track starts. The native result audio callback is bound separately
to `combat_over` (`0x00578d59..0x00578d6f` → `0x00578f70`); skipping
combat BGM at prepare does not bypass that callback. Result `2` selects
`wa15.mp3` (`0x00578fa6..0x00578fef`) regardless of entry mode.
Automatic Battle dispatches that result at `0x0057a9b5`; ordinary flee
also queues close with no positive delay (`0x0057a13f..0x0057a1c4`).
Neither entry opens a victory settlement for flee.
Automatic Battle uses the combat MT timeout and Fourth grade without
changing the manual Quick Combat or in-battle auto switches. Ask uses
the native `CommonDialog.xml` presenter when artwork is available and
a text-and-button fallback otherwise. The automatic settlement layout
still needs rendered comparison with the original.

The per-role EXP branch at `0x00572438` compares the role with the
stage's ready-role pointer (`+0x40`), not with any knockout event
source. The controller registers the settlement callback before the
stage's ready-role clear callback (`0x005742e8`, `0x00574310`); both
subscribe to `combat_over` at priority 1. The native insertion
search (`0x00529350`) puts the later registration before an equal
priority, and dispatch (`0x005625d0`) walks forward. Therefore the
stage clear (`0x0057b920`) runs before either settlement call
(`0x00579cff`, `0x00579f2c`). Both original builds place the clear
before the equal-priority settlement entry and bypass formula 29
after the pointer is cleared. Yaobow no longer awards the final
attacker extra EXP; the knockout's source and prize credit are unchanged.

Yaobow shares the cache across top-level combat playback types and does
not make a detached root available before its drain ends. The shipped
`H_TM05.3` fixture verifies stopped loop → status reuse, cold overlap
while draining, and expired tail → one-shot reuse. The field EFFECT GOB
acquires through the same manager (`0x0059bc5f` → `0x006302a8`).
Yaobow shares released-root availability between combat and the supported
`H_077`, `H_168`, and `H_187` field hosts on the same asset loader; their
draw resources stay scene-local. The shipped `H_077` regression checks
that a drained field root can back combat playback and a stopped combat
root can back field playback without reseeding CRT. Unsupported field
effects remain outside this pool.

The active group is separate from the released-root cache. Registration
inserts a new root ID into the active tree (`0x006303a5..0x006303d2`),
without stopping an earlier root. A native instruction probe of the
insertion routine (`0x00631e50`) retained twelve sequential roots.
Yaobow no longer evicts the oldest untagged one-shot when a seventh
starts; eight overlapping shipped `H_TM05.3` roots all emit their entry cue.

On a named-root cache miss the original uses the full lookup name
under `gamedata\effect\script\` and appends `.eft`
(`0x0062e4e7..0x0062e571` in both builds). Combat preserves the
requested relative path in both lookup and cache identity. It no
longer trims the name, substitutes a same-named root in a different
directory, or strips an explicit suffix before appending `.eft`.
The original manager uppercases the name (`0x00630224` →
`0x00641550` → `0x00673b5a`) but passes its separator bytes unchanged
to the parsed and released-root trees (`0x00520260`, `0x0062d100`).
Yaobow keeps those keys distinct while resolving both slash styles to
the same VFS path.
The original only inserts the parsed definition after opening and
reading succeed (`0x0062e57b`, `0x0062e5d8`, `0x0062e627`). A failed
lookup no longer poisons subsequent explicit starts of that name.
Case variants are filesystem lookup fallbacks only. Once a file has
opened, a read or parse failure stops that start; it does not switch
to another variant.
Both original builds also reject a named script whose root tag is not
`Effect` (case-insensitive comparison at `0x006288d4..0x006288f1`).
They also require an exact `OxnList` child (`0x00628ab1..0x00628aca`
→ `0x0063ef20`); the child-name search compares bytes at `0x005f50b3`.
During cold preparation, each `ObjectList` entry resolves its `ObjectId`
against the `OxnList` labels (`0x00628e0e..0x00628e36` → `0x0063eae0`).
The label comparison is case-sensitive (`0x0040947a`); a miss supplies a
null definition to the object factory and aborts preparation. Yaobow
keeps the unresolved slot for task indexing but fails preparation there,
without substituting the same-position definition or publishing drawables.
The map uses the original null-terminated label bytes, not lossy UTF-8
display strings. Inserting a duplicate label fails root parsing
(`0x0063ed13..0x0063ed1a` → `0x0063eefa`); the exact encoded labels of
all 499 shipped scripts pass this check at the top level.
The object factory chooses the bound definition's `Attr_Class_Name`
(`0x0063d989..0x0063da46`), not its node tag, and returns null if the
property is absent. Combat uses this property for bound objects and
rejects an absent class during preparation. In the 499 shipped scripts,
all object class properties agree with their node tags.
The normal task factory also reads `Attr_Class_Name` from the matched
parameter node (`0x00628fcc..0x00629037`). Decoding gives an authored
task class precedence over the node tag. If an admitted task has no
class, preparation now reports the failure and unwinds prepared objects
instead of falling back to the node tag. The original raises a C++
exception at `0x006290b1` when task creation fails; unregistered object
classes return null at `0x0063da44..0x0063da96`. Yaobow rejects
unsupported object and admitted task classes instead of registering
invisible objects or inert tasks. Raw decoding still preserves their
class names for inspection; the runtime does not recreate the task
exception or claim to implement undocumented registered classes.
The native parser enumerates only `Object` children of `ObjectList` and
only `TASK` children of `TaskList` (first match at `0x005f5060`, subsequent
same-tag sibling at `0x005f5110`). Other nodes do not allocate object
slots or consume a position in the parallel task parameter list.
Native task compilation walks the authored task IDs and reads one
corresponding parameter node per ID (`0x00628f1e..0x00628f36`,
`0x006290ef..0x006290fb`). Yaobow rejects a shorter parameter list
during task preparation rather than publishing a truncated action.
Cold preparation refuses an empty authored `ObjectList` or `TaskList`
(`0x0062947f..0x006294c1`), after the camera-permission sample at
`0x00629814..0x0062985e`, but before constructing objects. The runtime
checks the authored rows, not the filtered task list; omitting dummy
tasks does not turn a nonempty authored list into a cold-prepare error.
Named and embedded playback both enforce these requirements. Combat
checks the named root before caching the definition. A wrong-tag
script does not register an active root or fall through to a casing
alias; a later start can still load a corrected script.
This does not add retries to existing status/attachment owners.

If no runnable tasks remain, `TaskGroup::Update` returns before setting
completion (`0x005ec0c0`), and the root keeps its prepared group
(`0x00629c75..0x00629c7e`). The manager's combat poll takes the
still-prepared branch (`0x00630fc8..0x00630fd5`) rather than retiring the
root. Both field and combat playback preserve a prepared empty group
until explicitly stopped. A field root with an initial repeat count of
zero still releases on its first poll. No audited stock EFT compiles
to an empty task list.

Native effect-group teardown (`0x0062f260` → `0x00630920`) returns
attached roots (`0x006309f8`) and then outstanding detach tails
(`0x00630a70`) to the manager cache. Component unload and combat
deactivation now retire both kinds immediately, without waiting for
another object tick or returning already-idle roots twice. The native
manager also owns the parsed definition tree at `+0x44` (`0x0062c147` →
`0x0062e420`), so subsequent battles can use a successfully parsed
definition without reopening its file. Yaobow scopes that tree to the
shared asset loader rather than a single combat player. The bounded field
hosts (`H_077`, `H_168`, `H_187`) share their parsed source with combat
without sharing scene drawables. The `H_077` fixture mounts the script
only for the originating host and keeps textures available: combat still
acquires a drained field root, and a field definition can compile from a
source first parsed by combat.
The native manager shutdown (`0x005b5549` → `0x006359b0`) separately clears the
cache. The original's special cache reset entry (`0x00635880`) and its
normal group exit are distinct. A native dispatch probe with two
synthetic registered groups (cleanup leaves substituted) confirmed
that an uninitialized manager does nothing. An initialized manager
clears every registered group via `0x00630920`, then the auxiliary
tree at `+0x44` via `0x0062e3d0`, then resets the named cache at `+0x54`
via `0x0062bfa0` with threshold 32. Neither local unpacked executable
contains an absolute VA/RVA reference or a direct near branch to
that entry. That does not rule out computed dispatch or another
release. No Yaobow combat or scene transition invokes a special reset
without a verified native trigger.

Ordinary knockout (`0x0052bef0`) drains the timed status list and then
the everlasting list, in vector order within each
(`0x0053949e` → `0x005889b0`). Each removed row invokes `0x0052c320`
→ `0x0052e5f0` to stop its exact attachment before the knockout
notification. A probe of the native drain with synthetic rows
confirmed that it does not sort by skill ID. Full actor removal
separately sweeps remaining handles in ascending skill-ID order
(`0x0052db59..0x0052dc4c`). Before publishing knockout, the party actor
collects everlasting definitions from equipment, forge, and infusion
sources (`0x00539480` → `0x0042e6b0`, `0x0042fb20`, `0x0042fb70`)
and registers those definitions again through `0x00588260`. An acquired
everlasting status such as `7445` is not replayed just because its
duration is `-1`. The shipped equipment-triggered everlasting chains
use `9100` and have no attached `EF`; their primary modifier still
applies at zero HP. The handler samples combat MT for the primary
modifier and then for the secondary branch (`0x0057f02b`, `0x0057f0be`)
even though these equipment chains set the latter chance to zero.
Auto-revive bypasses the drain: it clears `EAST_F`, restores HP, then
removes only skill `7432` by ID
(`0x0052ea90..0x0052eae1` → `0x00588540`).

All three resolved status effects use `hook_ef_pos`, so their roots
snapshot the visible model's current X/Z, world Y=2, and full orientation
at application. `addStateEffect` uses the same actor binder as direct
casts (`0x0052e48f` → `0x0052dff0`); the fixed-position branch copies
all three model angles (`0x0052e1bd..0x0052e1c7`), not just yaw.
In `pick` and all three status scripts (including nested effects),
`T1` occurs only in target declarations. None of their position or
rotation tasks enables target-facing or look-at locking. A live
comparison is still needed for movement and teardown timing.
The status `7446` instead names `H_TY05_3` at `hook_ef_bottom`. Neither
the packed `Effect.cpk` nor its extraction contains that name.
`H_TY05_1` and `H_TY05.1` are different entries; the original attachment
manager returns an empty handle when the named template lookup fails
(`0x006302a8..0x006302c4` → `0x00630552`). The actor tests that handle
and skips inserting it on failure (`0x0052e4a1..0x0052e4a8` in both
builds). Yaobow records the attempt without a live binding so snapshot
synchronization does not retry it; explicit reapplication can try again.
Do not substitute either file. When a named status template does resolve,
it uses the direct cast's socket frame, including the live orientation,
local offset and X rotation. The socket test assigns an available template
only in its synthetic catalog, leaving the shipped definition unchanged.

The original weapon owner also passes repeat 1 for `Equip.EA_EF3`
(`0x00529d55`), and hard-stops its previous handle when rebuilding or
disabling (`0x00529cbd`, `0x0052a029`). Redundant show requests do not
rebuild it (`0x00529fe8`). Setup passes local translation `(0, 1, 1)`
and adds 90 degrees of X rotation (`0x00529d94` → `0x00627f90`) before
parenting the frame to the actor model (`0x00529dce`). Combat makes
one registration attempt per attach/show transition: natural completion
and missing templates do not trigger retries. The owned database has the
`EA_EF3` column but no populated entries among 188 equipment rows, so
the regression assigns shipped EFTs to a synthetic equipment entry.

The seven innate boss auras (`EFF20`–`EFF24`, `H_B20`, `H_B21`) use
the same one-repeat registration even though their root tasks run
indefinitely. The boss setup switches (`0x0052ce48`, `0x00531e17`)
invoke actor vtable slot `+0x180`; the actor tables use `0x0052dff0`,
which passes repeat `1` and flags `0` (`0x0052e041..0x0052e05d`).
A native dispatch probe captured those arguments for all seven names
with context and group lookup substituted. Both setup switches register
the left hand before the right for every paired aura; snapshot
resynchronization now preserves that slot order and visits actors in
roster order instead of using hash iteration. Actor teardown smooth-stops
the three stored handles (`0x0052dc4c..0x0052dc68` → `0x00639b60`)
in both originals, unlike the hard stops for status effects. Combat
unregisters the aura immediately and lets the old tail drain at its last
socket frame, even if a fresh aura is admitted before the tail expires.
Model visibility alone does not release the stored handles: hiding and
showing the model is not a new aura registration.
Ordinary monster knockout reaches actor teardown in the hit callback
with or without reserve entry (`0x0057a518..0x0057a520`, `0x0057a751`).
Combat keeps the old aura when a simulation snapshot is already
post-impact but the knockout cue is still pending. The cue detaches it
before starting the final-hit presentation rather than waiting for the
defeat animation or removing it before the impact.
Yaobow starts each aura once and keeps its root clock running until
owner cleanup rather than wrapping at the estimated visual duration.
The original-asset regression covers hand `EFF22` and ground `H_B20`
on their shipped models and bind sockets, through knockout and
reattachment. Combat monsters use actor vtable slot `+0x234` →
`0x0052b6e0`, which plays on the existing model at `+0x328`; its
missing-clip fallback (`+0x238` → `0x005704e0`) is a no-op. The
alternate action model swap (`0x00539180`, replacing `+0x328` at
`0x005393bd`) is in the party-role implementation of the same slot,
not the monster path, so boss aura playback does not need role-swap
handling. Native named attachment searches the current model
(`0x0052e2c5` → `0x0052b960`, `0x00662c50`) and parents to the
matching frame (`0x00662e8d`). The named-bind branch supplies additive
Euler angles `(90, 0, 0)` (`0x0052e1d1..0x0052e1fc` →
`0x00627f90`) without changing translation. The binder registers at
`(0, 1, 1)` (`0x0052e044` loads `0x0084c1d4` in both builds), the
same translation used on root reset (`0x0062882e`). The transform
publication reads that translation (`0x00629d43`), and parenting via
`0x00693800` preserves the local matrix. Yaobow uses the same named
binder for boss auras and direct casts: it composes the live socket
with the local offset and X rotation, or leaves the root unparented
at that local transform if socket lookup fails. A packed
`H_B20` regression compares actual particle spawn positions against
the same authored effect unbound, with a translated, rotated, and
nonuniformly scaled socket.

The original advances actor animation before the battle EFT group
(`0x00575333` before `0x00575369`). Yaobow publishes the active
combat model's detached pose, socket transforms and markers before
advancing the effects. The scene pass still updates the skin mesh
but does not advance that armature again. An alternate model first
created after the early pass can still receive its first tick in the
scene pass at the frame-start rate. The packed `H_B20` test checks
that a changed actor transform reaches emission without waiting for
the scene pass. Live visual comparison remains a separate check.

The original adventure callback (`0x0058e0d0`) ticks `palScriptExe`
(`0x0058e0e4`) and dispatches `TimeScript` (`0x0058e0f5`) before its
conditional scene update (`0x0058e13f`). `TimeScript` accumulates time
before its dispatch checks, and resets elapsed time when due even if
the subsequent busy check prevents dispatch (`0x005ffd86..0x005ffdbb`).
That check rejects only when `palActorController` has mode zero
**and** the script manager still holds a current context. Script lock and
standalone Task 11 camera ownership both set mode zero; neither blocks
dispatch into an idle VM. Active-controller callbacks may preempt older
scripts. A context that just returned is still present until the next
manager tick.
`giTimeScript` passes the authored seconds through unchanged to the
period field (`0x005d7970` -> `0x005ffce0`).
The accumulator is stored as f32, but the due comparison still uses
the wider x87 sum. Dispatch prepares and queues an execution context
(`0x005ffeb7` -> `0x007dc490`); the script body runs at the next
`palScriptExe` tick (`0x007dcb70` -> `0x007dcd2a`), not during the
timer check.
Within the scene path,
`0x00519930` updates the GOB registry before `0x005199a8` calls the
scene's EFT manager. The GOB update (`0x005a6480`) walks its registry
in ascending, case-sensitive name-byte order (`0x005a7570`/`0x00406260`;
verified by executing both lookup and traversal). It calls the `+0x34`
Update virtual only on active objects,
and therefore visits SOUND and OBSTACLE in one traversal. This establishes
the outer phase order, not the ordering of script callbacks initiated
inside a world update. Yaobow now schedules ambient SOUND and OBSTACLE
together by raw GOB name, checking the enabled flag at each visit. SOUND
still uses engine audio components for playback and teardown, but only
the world pass advances the gameplay schedule. Equal names retain file
order in Yaobow; native duplicate insertion has not been verified.

A native traversal probe bracketed the registry with `giRandInt(0,100)`;
from CRT state 1 the script returned 41, the active hooks consumed three
range draws in SOUND/OBSTACLE/SOUND order, and the next script returned
69. The update virtuals were stubbed to draw, so this establishes dispatch
order, not the internal update sequence. The MACHINE update (`0x0059f000`)
also occupies the `+0x34` slot. A mixed registry probe with a MACHINE
timer between OBSTACLE and the last SOUND produced script rolls 41 and 24
around four world draws. Yaobow now registers supported MACHINE timers,
FLOAT boarding callbacks, and item-activation tasks in that same raw-name
pass. The regression uses an actual timer startup draw and verifies that
the subsequent engine tick does not advance ambient RNG again.
Supported Task 17 linked-touch controllers now dispatch in that pass too.
Executing the native `0x00598aa0` update confirmed that the target's
`+0x50` touch virtual runs synchronously on the first update and is not
reissued after completion. For an obstacle, an accepted touch can sample
its Task 19 waits immediately at the source's visit. The target's own
update still occurs at its registry position: later targets can advance
in the same pass, while earlier ones have already had their update.
The expanded synthetic mixed regression includes that synchronous draw
and moves the next script result from 24 to 78.
Yaobow resumes the main VM and existing task contexts before the
world pass, then checks the opt-in periodic timer. Both a newly queued
periodic function and a newly queued GOB task 2 function wait until the
next VM tick; task 2 uses the same native queue at `0x00597f81`.
Native insertion (`0x007dc490`) suspends the current context and puts
the new one on top. The next manager tick executes only that context.
After return its name remains reserved until the following tick, when
the manager removes it and resumes the older context in that same tick
if it is runnable (`0x007dcb70`). The removal path at `0x007dcbf5`–
`0x007dcc9c` retires only one entry: if a new event preempted an already
completed callback, that older callback is still reserved for one more
tick. Yaobow follows this priority and retirement order. Native queue execution
with stubbed script bodies and an interleaved Yaobow regression both
produce script rolls 41, 34, 24 around three world draws from CRT seed 1.
Yaobow applies the periodic dispatch gate and keeps `TimeScript` and
`palGameOMTask_script` as separate queue identities even when they name
the same function. The native GOB task 2 startup uses the same mode gate
(`0x00597e41..0x00597e6c`); Yaobow applies it to boarding, timer, and
item-activation tasks. Like obstacle contact, this gate sees Task 11
ownership at the object's own position in the GOB pass. These task groups
settle independently of their queued callbacks because the native status poll
uses the bare key.

Yaobow advances scene effects after these GOB callbacks and timer
resampling. In a native scene-dispatch probe, an initial script drew 41
from seed 1; the GOB hook seeded 7 and drew 61, the EFT hook drew 17422,
and the next script drew 15215 (raw CRT values). Reversing the GOB and EFT
hooks would change both the effect sample and the next script sample.
The hooks exercised the real CRT routines with synthetic consumers, not
all the original task implementations. The scene's skip flag bypassed
both native passes; the mapping of that flag to all adventure modes has
not been established. The standalone field save state has a separate
callback that does not enter the scene update, as described below.

Within the EFT manager, `0x0062f451` advances root task groups before
`0x0062f484` enters the object-class traversal. Preparing a root registers
its `RtkPrtStdAtomicObject` children (`0x0062969b` / `0x006296dd`) by
appending to the class list at manager `+0xb0` (`0x0062f776` /
`0x00632aa0`). The particle visitor (`0x00631523` / `0x00631540`) follows
that list, not GOB or effect names. An original manager probe appended
`z_emitter` before `a_emitter` and observed root work, then those emitters in
append order, using synthetic callbacks and the real CRT. Yaobow now
separates scene root task updates from object updates across all supported
scene effects, rather than running both for each host in turn. The
`H_077` asset verifies that root updates alone do not consume its particle
birth draws. The shared field player finishes its root and nested task
passes and evaluates the camera before bounded GOB particle updates
consume the shared CRT stream. A scene-wide registration sequence merges
attached root scans by creation order and bounded GOB particle batches
with general emitters by append order,
including general nested emitters that re-register after startup. Bounded
standard particle draws also use this sequence in the regular particle
pass, instead of falling back to ordinary scene transparency. Detached
tails keep their original keys; a released emitter gets a new key when
re-registered. Bounded detached retirement polls after attached root updates and before
nested tasks or object updates; the native pointer-keyed iteration
order across all detached roots is not reproduced.
The stock M07/4 regression exercises the shared frame with `H_165`,
four bounded `H_077` dust effects, then `H_065` in authored order.
The M14/3 regression covers 22 general roots followed by six bounded
`H_187` walls, including all 18 authored instances of `H_059`.
The bounded walls keep their emitters hidden at activation. Native
Play (`0x00639a10` → `0x00629880` → `0x005ec080`) arms the tasks
without running them; the first root update (`0x00629c50`) runs
their zero-wait Show tasks before the particle phase.

The EFFECT GOB's active-state virtual (`0x0059bc00`, vtable `0x00849c14`
slot `+0x9c`) is called during initial object setup (`0x005998d6`) and
on state restore (`0x0059be16`). Inactive setup without a valid handle does
not create an effect. Enable forcibly releases a valid old playback
(`0x00639a80` with argument 1), requests and prepares a new root
(`0x00630170` → `0x00629810`), attaches it, and plays it. Repeated enable
therefore appends new particle entries rather than preserving the old
positions. Disable instead detaches the playback for draining
(`0x00639b60` → `0x00629b60`); the particle virtual sets the no-birth
flag passed to `0x006447c0`. A draining particle object can stay in the
class list without drawing birth randomness. The drain duration is the
maximum child lifetime reported by the child virtual `+0x34`
(`0x00629c01`); standard particles return authored life plus bias
(`0x006108e0`). The manager checks the stored countdown before the object
pass (`0x0062f462` → `0x006312a0`): a positive value is decremented and the
object still gets that frame, whereas zero or less releases it before
object updates. Native execution with stubbed leaf calls confirmed both
expiry branches and confirmed that the no-birth flag runs aging and
publication but bypasses both emission and births.

Yaobow orders the bounded scene particle hosts by playback activation,
including repeat enables and re-enables using an existing draw pool. The
sequence belongs to the scene and is initialized at load. A two-host
`H_077` test reverses playback order without changing owner order and
checks the per-host particle samples and the following script roll.
The bounded `H_168` strips, `H_187` walls and `H_077` dust keep their
detached draws at the frame captured on disable and do not recycle them
until the native expiry poll. A replay during drain starts a separate
playback. `H_168` discards its task-owned trails on disable and keeps
fading its source strips on the tick that reaches zero; their pool becomes
available on the next poll. For `H_077`, disable also cancels the scale
and color tasks.
The cylinder captures its current alpha divided by 0.8 seconds
(`0x0060bd70`), and each update subtracts that fixed rate from the
**current byte alpha** (`0x0060c5c0`), truncating and clamping at zero.
An original cylinder probe with mocked color access and publishing
produced 123 → 121 → 119 over two 0.01-second ticks with unchanged RGB.
With native runtime precision initialized, the stock `H_077` cylinder's
alpha 254 drops to 250 at delta bits `0x3c4e69a1` in both builds;
the wider mode would give 249.
The shipped `H_077` regression checks the detached fade, stopped scale
and particle births, overlapping replay, and eventual pool retirement.
Natural completion has a different boundary: `0x00629c50` resets and
deregisters the children as soon as the task group reports completion,
before the object phase. On the next root update `0x006310fb` decrements
the remaining turns and releases a one-shot root at zero. Native
execution with mocked task and management leaves confirmed the reset,
one-shot release and two-turn reprepare branches. The `H_077` host
likewise stops object updates on the completion tick and pools the root
on the following root tick.
Unsupported EFT classes, other GOB families, late interaction scripts,
and a live mixed-frame comparison remain open.

On the first active Rotate write to a locked camera, `0x006079c0` saves
the angles, clears the lock, and extracts Euler from the current frame
with `0x006677d0` before applying the write. Rotate Stop (`0x00620ea0`)
applies the absolute-stop vector before writing the authored
`LockedLookAt` flag, even when it is false. Relocking restores the saved
angles (`0x006071e0`).

Revolute Start/Update/Stop (`0x0061fbc0`, `0x0061fc80`, `0x0061fd30`)
use incremental X/Y/Z motion. Despite the field names, the camera
adapter (`0x00607630`) uses `Center_Vel` for angular velocity and `Angle`
for signed per-axis position correction. `Attr_Add_Vel` accelerates
from the initial center velocity toward the authored `Attr_Add_Vel_*`
vector, advancing velocity before rotation. The origin can be captured
from a locked non-inheriting camera's target at Start. The adapter
rotates around that origin, then nudges each coordinate toward it
without crossing it; a negative correction moves away. Correct Result
reapplies the missing rotation (or reverses the overshoot), but uses
the absolute remainder for both acceleration and positional correction.
In six one-second CA16 updates, `Angle_y = -5` adds 30 to eye Y without
rotating X/Z; the separate Position task adds 8.5 for a final eye of
`[-5, 96.5, -74]`. Native probes also verified an oblique three-axis orbit
with acceleration and Stop overshoot.

Targeted emulation of the RevoluteTask reader (`0x0061f8a0`) substituted
property lookup and confirmed that origin, angle, center velocity and
end velocity accept signed integers and floats, default to zero and use
exact lowercase axis keys. End velocity is read even when Add_Vel is
off. The typed decoder now follows these reads; camera orbit math and
shared predecessor timing are unchanged.

PositionTask reads positive `Attr_Add_Vel` at `0x00625c52` and the
three end-velocity components at `0x00625c81..0x00625d0c`. Its
velocity-mode Start (`0x00625ef3..0x00625f3e`) derives acceleration
from the initial and ending velocity over the authored leg duration
(one second if nonpositive). Update (`0x00626144..0x00626192`)
stores the incremented velocity before passing velocity times delta
to the position adapter. Velocity-mode Stop does not snap or undo an
overshoot. The absolute-destination branch does not derive acceleration
from `Attr_Add_Vel`.

The combat camera adapter now honors that flag, including the authored
zero end velocities on CA5 and CA15–CA18. Original Position Start,
Update and Stop executed against the native camera position adapter:
CA4's half-second ticks reach Z `-298, -81, 67, 146, 156`, and CA5's
second move reverses on its overshooting final tick. Shipped-asset
regressions exercise both intro sequences. This slice does not change
non-camera Position playback, rollback intervals, or explicit
interruption behavior, and does not establish live-original parity.

For an absolute camera destination such as H_TL06.2's
`[56.9, 93.5, 174.2]`, native Stop at `0x006263f0` writes the saved
destination through the position adapter with `additive = 0`. The
scheduler calls Stop immediately after the final Update. In an emulated
overlapping-motion fixture, the final additive update left the camera
at `[40, 35, 70]`, then Stop overwrote it with `[30, 40, 50]`. An
inherited camera likewise replaced its `[15, 20, 25]` offset with
`[30, 40, 50]`, without changing the existing view basis. Yaobow now
publishes the matching result on the completion poll for both camera
modes, with velocity-mode motion unchanged.

Nested EffectObject Position tasks use the same task clocks but a
different adapter: `0x0060f347` resolves Position to subobject `+0x1c`.
Its getter `0x0060fe60` reads the current local translation; setter
`0x0060ff50` adds or replaces that translation and calls `0x00610200`
to rebuild the child frame. The authored translation is restored by
object reset (`0x0060f930`), not by each update. Yaobow now keeps that
local position between ticks, captures it for the next task, and
holds the final translation after a finite movement ends.

The original PositionTask and nested adapter, executed with no child
renderer, moved an H_142 fixture from `[0, -100, -110]` to
`[0, 212.5, 427.5]` and `[0, 212.5, 1427.5]` in two quarter-second
updates. A regression uses the task decoded from shipped H_142 and
checks the position inherited by a child sprite, a following absolute
move, and reset. Native rollback probes verified discarded overshoot,
separate outbound and return holds, a return snap to the captured
origin, and CRT draws at startup and after the return even with zero
time bias. Other adapters, property inheritance and facing/bias
behavior beyond these probes remain open.

After RenderWare initializes x87 to 24-bit precision, Position
rollback rounds each operation. The initial duration adds Expect_Time
before subtracting Time_Bias (`0x00625e3a`); the return path does the
reverse (`0x00626200`). With seed 1 and both fields set to `0.05`,
the original blocks yielded duration bits `0x39033400` and
`0x3d66d835` respectively, using the first two CRT draws. The rounded
elapsed sum determines both displacement clamping (`0x0062611c`) and
leg completion (`0x006261a1`). With previous elapsed one float below
1 and delta `0x33400000`, the adapter receives a step of `0x33800000`,
the full remaining time.

Absolute Position multiplies the rounded destination difference by
the rounded reciprocal of duration on Start (`0x00625e79`) and after
return (`0x00626263`). From Y `0.1` to `42.3` over `0.9` seconds this
gives velocity bits `0x423b8e3a` and a first `0.125`-second eye Y of
`0x40bec16d`; the final camera snap remains `0x42293333`. The Add_Vel
update rounds `acceleration * step` before adding it to velocity.
With starting velocity `0.1`, end velocity zero, duration `0.9`, and
delta `0.2`, it stores velocity `0x3d9f49f4` and sends displacement
`0x3c7edcba`. Both dumps were checked with the original x87 startup
helper and instruction blocks, intercepting the adapter call and
substituting CRT draw results for the duration probe. World-eye camera
rollback uses the shared Position leg clock: a native CameraObject probe starting at
Y=0 with velocity 2, one-second legs and holds of 0.25 and 0.5 seconds
produced Y `0, 1, 2, 2, 1, 0, 0, 0.5` and drew CRT samples at Start
and on return completion. The inherited camera instead captures zero,
overwrites the pending displacement, and publishes it once before
restoring the default `[0, 1, 1]` (`0x00607020`). Running the original
task, adapter, and publisher with the matrix call intercepted yielded
Y/Z offsets `[1,1], [1,0], [1,0], [1,1], [-1,0], [0,0], [1,1],
[0.5,0]` on those same ticks, with identical CRT draws. On the return
boundary the origin write replaces the last incremental write in the
same tick. This verifies the values passed to the publisher, not the
live original camera matrix.

Billboards and particle emitters also store Position persistently, even
when no Position task is running. The billboard interface at object
`+0x18` reads and writes billboard data `+0x1c` (`0x006052a0` /
`0x00605370`); reset `0x00604fb0` restores the authored position.
The particle Position interface at object `+0x18` uses emitter `+0x70`
(`0x00613680` / `0x006136b0`) and rebuilds the emitter frame through
`0x006466c0`. It does not write existing particles' positions. The
corpus contains four billboard and 139 particle Position bindings,
including six particle rollback bindings. Native H_221 task and adapter
arithmetic at 24-bit precision moved emitter Y from `-20` to
`13.333332`, `29.999996`, and `24.791656` on 1, 1, and 1.25 second
updates, retaining the final sample after Stop. Yaobow regressions
verify that new particles spawn at these translated origins without
relocating earlier births, and that an absolute billboard move retains
its destination until restart. This is not a live-original render check.

Clump Position uses the model translation at `+0xac`: getter
`0x0060a080` reads it and setter `0x0060a0b0` adds or replaces it
through model method `0x00665800`, which rebuilds the frame after the
write. Clump reset `0x006099e0` passes authored translation at Clump
`+0x128` to the same model method. Executing the original Position
tasks for H_B09_X02.2 with the graphics calls bypassed produced local
Y `300 -> 175 -> 50 -> 55 -> 60 -> 55 -> 50`; reset restored `300`.
The shipped-task regression verifies that the combat scene entity
publishes these translations and holds the last destination between
tasks and after Stop. Clump face-target rotation remains separate.

Cylinder Position getter/setter `0x0060c7c0` / `0x0060c870` operate on
the cylinder data vector at `+0x24` through `0x00642d20`; reset
`0x0060c4c0` reapplies the authored vector. SequnceAnimObject uses
billboard data `+0x1c` via `0x00615730` / `0x00615800`, and
`0x00615360` restores the authored position. Original tasks and
adapter/reset routines executed with graphics rebuild calls bypassed
produced Y `341 -> 228.5 -> 3.5` for H_090 (velocity) and
`15 -> 29.583332 -> 50` for H_401_X01_1 (absolute), with the same
position after Stop and the initial position after reset. Combat
mesh regressions exercise both shipped bindings.

Strip Position `0x00618f60` / `0x00619070` stores translation at object
`+0x58`. It publishes through the ordinary frame rebuild `0x00619a70`
or the attachment offset setter `0x006474b0`; reset `0x00618a60`
restores the authored value. DynamicStrip `0x0060e580` / `0x0060e730`
stores the current origin at `+0x5c`; emitter frame rebuild
`0x00649450` does not rewrite trail history, which advances separately
via `0x0060e3d0` / `0x006489e0`. Executing the original task and
adapter/reset paths with graphics bypassed confirmed H_496_X01 Strip Y
`100 -> 50 -> 0` and EFF13 DynamicStrip Z `0 -> 175 -> 437.5`, both
holding their last value through Stop and returning to the authored
origin on reset. Regressions check Strip mesh placement and translated
DynamicStrip trail samples. Native trail cadence and attachment
transforms are not established by these probes.

DynamicStrip's sample-admission loop (`0x00648b10`–`0x00648d04`)
compares the world translations of both endpoint frames, not the
distance traveled by the strip center. It skips a sample only if all
six previous components are strictly within the current component's
`±0.0001` bounds, rounded in the 24-bit precision mode established by
RenderWare. At world Z `±2048`, one bound rounds to the endpoint itself,
so both original dumps admit even an unchanged pair. At Z `1024`, an
unchanged pair does not qualify. The last pair survives removal of
expired entries. Combat tests both transformed edges of the authored
width, including rotation without center movement. With a 0.5-second
life and 0.125-second ticks, both native builds keep only the seeded
sample at Z 1024. At Z ±2048 they add a second, full-life sample on
the first update and another on the second. The same first-tick
duplicate occurs with endpoints at X 201 and 2201, even though the
other endpoint remains within its rounded bounds.
The native draw loop (`0x00648e6c`–`0x006490aa`) submits the stored
endpoint pair from each adjacent sample. Yaobow now retains both edges
through rendering rather than rebuilding a camera-facing ribbon from
the sample centers and current scale. An emulated draw with a wider,
rotated second pair verified all four vertex positions at the native
submission boundary. The mesh regression checks those positions in
Yaobow's quad order. Native draws from newest to oldest. In endpoint-only
mode (`Attr_StripSystem_Sample`), it copies just the newest and oldest
entries before calculating segment count; 95 of 301 authored flags were
enabled. U advances from `0.5 / texture_width` in steps of
`1 / segment_count`, capped at 1. In both original builds, the product
of index and step rounds before the inset is added (`0x00648e7a..0x00648e9d`).
For a 16-pixel texture, 21 segments and index 5, native runtime U is
`0x3e89e79e`, not the wider-mode `0x3e89e79f`.
The left edge uses V `0.5 / texture_height`, and the right edge uses 1.
The draw loop truncates `alpha_byte * remaining_life / life` to a byte.
The newer pair and the older right vertex use the newer alpha; only the
older left vertex uses the older alpha. Zero alpha stays zero. With a
256×128 texture, life 0.5 and remaining lives 0.5/0.125, emulated
endpoint-only submissions yielded alpha bytes `[125, 125, 31, 125]`
from input 125. A three-sample probe checked draw order and the
intermediate U of `0.501953125` in ordinary mode.

The native update (`0x006489e0`) inserts the first pair before aging
live samples. It subtracts the tick delta from each sample's remaining
life and removes samples at zero or below (`0x00648a92..0x00648aa7`).
Pairs admitted later in the same tick start at full life. With a
0.5-second lifetime and a 0.125-second first tick, the emulated first pair
had 0.375 seconds left. At nonzero authored FPS the cadence gate opens at
`elapsed >= 1 / fps` using the rounded sum and clears its clock rather
than keeping the excess. In both original builds at 10 FPS, prior bits
`0x3c4ccccd` plus delta `0x3db33332` hold; delta `0x3db33333` admits
the new pair. All 301 authored `Attr_StripSystem_Fps`
properties across the 499 shipped EFTs were zero; weapon HEFs were
excluded.

DynamicStrip FPS (`0x0060e108..0x0060e133`) defaults to zero and uses
the same native integer accessor as SequenceAnim FPS
(`0x00614d6b..0x00614dc8`, default 60) and SequenceAnim `Attr_Center`
(`0x006150c0..0x006150f6`, default 1, positive enables centering).
With only property lookup substituted, all three readers retained the
low 32 bits after float truncation: `2^32 + 512` becomes 512 and
`2^32` becomes zero. DynamicStrip passes the word to `0x006485e0`,
which zero-extends it for the reciprocal (a raw `-7` therefore means
`2^32 - 7` FPS); SequenceAnim instead makes a signed conversion at
`0x0061514c`. The decoder matches both interpretations without
changing the task or draw cadence logic.

The DynamicStrip EFT transform reader (`0x0060deb0..0x0060e061`) accepts
integer and float position, rotation and scale values, using lowercase
axis suffixes. A native fixture substituting only property lookup
confirmed these keys, zero position and rotation defaults, and unit scale.
This does not change the separate weapon HEF reader.

DynamicStrip frame rebuild `0x00649450` saturates negative local scale
axes in the stored scale vector. The constructor, reset and ScaleTask
adapter (`0x0060e5b0`) all use this path for normal EFT strips. With only
the graphics calls substituted, an absolute write `(-2, 0.015625, 14)`
stored `(0, 0.015625, 14)` and a following relative write `(1, 0, -15)`
stored `(1, 0.015625, 0)`. Combat retains those values between task writes
and restores the saturated authored scale on restart. Parent scales
remain signed. Unlike Clump, DynamicStrip rebuilds the frame even when
all local axes are zero.

The DynamicStrip combat wrapper dispatches update and draw separately
(`0x0060e3d0` and `0x0060e400`). Hide (`0x0060e4a0`) disables both
without clearing samples; Show (`0x0060e480`) re-enables both.
Smooth stop sets the emission-disable byte (`0x0060ed00`) but does
not change visibility. Emulating those wrappers confirmed that a
visible strip still updates and draws during smooth stop, while a
hidden one does neither. First-sample initialization precedes the
emission-disable check. Yaobow preserves these distinctions.
The draw wrapper also checks the group's `DistanceClip` flag
(`0x0060e414..0x0060e472`) against the world origin of the emitter frame,
which parents the two edge frames (`0x00648814..0x0064882e`). It does not
test the endpoints or old samples. Yaobow applies the inclusive 1200/1800
cutoff at battle submission; sampling and aging continue outside it.
The separate attachment initializer at `0x00648860` is called by the
weapon HEF wrapper, not the standard combat EFT constructor. A
64-tick update probe retained all 64 samples with a two-second
lifetime. Yaobow likewise keeps live samples until expiration and
grows the ribbon mesh as needed. Endpoint-only mode keeps the same
live history but allocates a single quad for the newest and oldest pair.

The standard DynamicStrip initializer (`0x648630`) rejects a null
texture and zero or negative width and lifetime before creating endpoint
frames. The object reader forwards the result of both texture lookups
(`0x0060e179`, `0x0060e19c`) and only enables the object on
initializer success (`0x0060e234..0x0060e298`). Emulating the
initializer with reset and frame operations substituted confirmed
that a missing texture creates no frames, while a valid texture and
dimensions create all three. Combat no longer substitutes a glow or
advances the history for a missing texture. All 27 distinct texture
references in the 476 shipped DynamicStrip objects resolve in the
extracted texture tree. The separate weapon HEF path is unchanged.

The standard reader defaults width and life to zero and accepts numeric
integer properties for both (`0x0060de45..0x0060deaf`). Additive blending
requires a positive integer conversion and defaults off (`0x0060de1c`).
The four color channels default to 255 and keep the low byte of the
converted value (`0x0060e053..0x0060e107`). An emulated reader with only
property lookup substituted verified these defaults, integer dimensions,
signed and fractional blend flags, and wrapped color bytes. All 476
shipped records explicitly author these fields with values unchanged
by the correction.

The DynamicStrip
frame adapter (`0x649450`) also saturates negative local scale axes
to zero before X/Y/Z rotation and translation. An instruction probe
with frame operations substituted captured `[-2, 3, -0]` becoming
`[0, 3, -0]` and confirmed the rotation order. Yaobow applies both
rules only to DynamicStrip objects; parent transforms can still
reflect the ribbon, and weapon HEF strips keep their own socket path.

For shipped CA50, native Start and one-second Update calls for Revolute
then Position, in authored order, move the eye from `[-112, 27, 361]` to
`[-29.618946, 27.726595, 361]` at 60 seconds and
`[47.642334, 36.753700, 361]` at 120 seconds. The probe ran the original
camera adapters and scalar matrix multiply (`0x0069a570`), supplying the
frame's current eye with an identity basis and unit-axis normalization at the
RenderWare boundary. The matrix multiply rounds its wide dot products to
float, then the adapter translates back to the absolute eye and stores it
before applying its per-axis correction. Yaobow follows those rounding
boundaries; previously the vertical coordinate drifted by about 0.00014
units by the 60-second sample. The shipped
asset test also checks the camera stays registered at the final eye when
its motion tasks finish. These samples do not establish presentation
timing or rendering parity in a live original run.

Other combat call sites supplying named targets, nested effect
permission and manager lifetime rules, Clump matrix/Euler conventions
and nested full-axis rotations still need tracing and live visual
verification.

Focused regressions cover velocity-first acceleration and final-frame
overshoot, current-pose capture, the distinct completion snap, repeat/hold
boundaries, unchanged return acceleration, persisted final poses and replay
reset. Shared process-global RNG state, inherited scheduling, object
adapters, owner/loop cleanup and original-game visual comparisons remain
open; this milestone does not close the rollback-parity todo.

Validation passes 125 combat unit tests, five combat E2E tests, nine EFT
decoder/corpus tests (all 499 original EFTs), the game build and targeted
format/whitespace checks. No new running-original visual comparison was
performed for this slice.

### EFT ChangeColor captures, repeated phases and byte writes (partial implementation)

The owned original reader `0x0061c080` stores the Alpha-only and Total flags
at `+0x88/+0x89`, the normalized target at `+0x58..+0x64`, rollback at
`+0x90`, time bias at `+0x9c`, and the two holds at `+0xa4/+0xb0`.
Targeted emulation substituting property lookup confirmed the flags test
positivity after integer conversion. Missing end channels default to
zero; integer and float inputs are truncated to integers and masked to
their low byte, not clamped. The three timing fields accept signed
integers and floats and default to zero. The combat decoder matches
these reads without changing color adapters or predecessor timing.

Start `0x0061c350` passes Total to the object's color interface and reads
its current byte RGBA. It captures those bytes normalized by `1/255`.
Alpha-only copies the captured RGB into the effective target: it preserves
startup RGB, not RGB subsequently written by another task. The task keeps
its own float accumulator and multiplies `(effective_target - capture)`
by a single rounded reciprocal of duration (`0x0061c486` and `0x0061ca92`);
dividing each channel directly can change the displayed byte. Both
original builds publish 44 instead of 43 in the regression fade from
alpha 247 to 17. The task does not feed displayed, byte-rounded colors
back into its integration. Rollback chooses a duration using the CRT draw at
`0x0061c453`; the return leg reuses that duration.

Update `0x0061c510` spills RGB products to float before addition and keeps
the alpha product on the x87 stack. In the normal 24-bit precision mode
set by RenderWare startup `0x00841404`, the alpha multiply still rounds
before the addition. With accumulator, velocity, and delta bits
`0x3ebfde48`, `0xbf6d038e`, and `0x3ec7a5c9`, both original dumps
publish alpha byte 3 after executing that startup helper, versus 4
if left in the CRT's 53-bit mode. The combat regression covers both the
stored accumulator and published byte; the bounded dust task uses the
same single-precision update and publication. Publication writes
`truncate(value * 255 + 0.5)` narrowed to a byte. The conversion explicitly
selects truncation for a 32-bit x87 `FISTP`
(`0x0061c66f..0x0061c719`); wrapping is distinct from saturation. Invalid
masked conversions produce `0x80000000`, whose low byte is zero.
Ordinary transitions use the full final delta before completion Stop.
The bounded `H_077` cylinder's alpha-only task also uses the normalized
accumulator and rounded byte write. From alpha 255 to 0 over 0.2 seconds,
both original builds publish 128 at the 0.1-second midpoint, not 127;
completion still snaps to the authored target.
Rollback clamps movement to the remaining full leg and discards overshoot:
the outbound boundary snaps the accumulator and display to the effective
target and negates velocity; the return boundary restores the capture,
draws the next duration at `0x0061ca65`, and rebuilds velocity. Holds are
prechecked, so a threshold-crossing frame remains entirely held. Each
running update can finish at most one leg.

Completion Stop `0x0061cae0` writes the effective target. Cancellation
through task-group destruction is not completion Stop and must not apply
that snap. The combat player now retains current colors between frames,
stores separate four-channel task accumulators, implements these phases
and byte writes, and restores authored colors on explicit restart. As with
Scale/Rotate, zero-duration tasks avoid deliberate division-by-zero/NaN
propagation; ordinary completion still snaps on its running tick.

The 499 original EFT trees contain **4,710 ChangeColor tasks**:
**3,383** Alpha-only, **629** rollback and **23** Total. There are **652**
nonzero authored time biases, including **485** rollback tasks; first
holds are nonzero on ten tasks and second holds on four. Two expectations
are zero; none is negative. All four end channels are present and within
byte range in this corpus.

This is not color-rendering parity. The native billboard Total setter
`0x0040f890` is a no-op; its getter `0x006056b0` and setter
`0x006056f0` access material byte RGBA. Total/material semantics on other
objects still need tracing. The current combat renderer does not propagate
runtime color into clump materials or particle emission colors; decoding
Total does not implement those adapters. Native Decress/Incress composition
also remains unverified. These concrete gaps are tracked separately in
`p119-eft-native-color-adapters`, alongside the existing rollback, lifecycle
and shared-process-RNG work.

Regressions cover alpha-only current-color capture, persisted results and
restart, accumulation without quantization feedback, byte rounding/wrap,
invalid conversions, zero-duration completion, randomized repeated legs
and both prechecked holds. Validation passes 128 combat unit tests, five
combat E2E tests, ten EFT decoder/corpus tests (all 499 original EFTs), the
game build and targeted format/whitespace checks. No new running-original
visual comparison was performed; no parity todo is closed by this slice.

### EFT particle color adapter and independent alpha fading (partial implementation)

The particle object's constructor installs color-interface vtable
`0x0084b77c` at object `+0x2c`. Its backing emitter is at object `+0x5c`.
The methods establish behavior more specific than multiplying a particle
by the latest task tint:

- SetTotal `0x00613860` stores the flag at emitter `+3`.
- Get `0x00613880` returns rounded byte RGBA from the emitter's constant
  float color at `+0xd4..+0xe0`, not a live particle's animated color.
- Set `0x006139a0` clears the emitter's color-gradual flag at `+0x13c`
  and writes the supplied byte RGBA normalized by `1/255`.

The existing-particle update `0x00645260..0x006452dc` first checks Total.
When set, every live particle receives the emitter's constant color.
Otherwise, color-gradual updates the particle's stored color from its
own lifetime ramp. When both are disabled, the particle's current float
color is left unchanged: an ordinary color-task write therefore freezes
existing particles at their previous ramp colors, rather than tinting
them or allowing their ramps to continue.

The spawn path `0x00646d2e..0x00647008` also checks Total and color-gradual.
With Total set or the ramp disabled, newly emitted particles copy the
constant emitter color at `0x00646fe7`; otherwise they use their authored
start/end color ramp. SetTotal takes effect on the startup tick, before
the color task's first running write. The combat player now keeps both
per-emitter controls and per-particle current colors, so these distinctions
survive subsequent task updates and completion.

The original loader reads independent `Attr_Prt_Color_*`,
`Attr_Prt_ColorGradual` and `Attr_Prt_Alpha_AutoGradual` properties.
Constant RGBA defaults to white; missing ramp channels default to zero.
Both gradual flags default to one and test positivity after integer
conversion. Targeted emulation substituting property lookup confirmed
that `0.75` disables a flag and `1.75` enables it. The same probe verified
that the pre-render reader (`0x00613011..0x0061303f`) accepts signed
integers and floats and defaults to zero; only its decoded input changes,
not the existing warmup scheduler.
The loader's constant color normalization is at
`0x006121aa..0x00612226`, color-gradual selection at
`0x00612390..0x006123d2`, and automatic-alpha selection at
`0x00611dd2..0x00611e11`. The decoder now preserves those fields and the
low-byte conversion of authored particle channels.

Targeted emulation of the constant and ramp color readers
(`0x006120f8..0x0061222f`, `0x006123a5..0x006128a0`) substituted only
property lookup and confirmed that all twenty channels accept both
integer and float inputs. The original truncates fractional inputs and
keeps the low byte (`-1.75` becomes 255; `257.5` becomes 1) before
normalizing. The combat decoder matches that conversion; color sampling
and blending are unchanged.

Automatic alpha is a separate render-time operation. The native renderer
computes `1 - age/life` at `0x0064592f..0x00645958`, rounds the current
float RGBA to bytes, then optionally multiplies the alpha byte by that
factor and truncates it (`0x00645a78..0x00645ac8`). Disabling the color
ramp does not disable this fade. Both the depth-tested particle mesh and
the projected sprite path now share that color calculation, replacing
their synthetic `1 - 0.4 * age/life` fade for native particle objects.
Legacy RumpShahdow afterimages retain their previous behavior.

Regressions exercise constant/ramp colors with automatic alpha enabled
and disabled, startup Total behavior, freezing versus replacing existing
particle colors, new-particle colors after task writes, independent
render-time fading, and reset on explicit restart. Validation passes
130 combat unit tests, five combat E2E tests, eleven EFT decoder/corpus
tests covering all 499 original EFTs, the game build and targeted
format/whitespace checks.

This supersedes only the particle propagation gap in the previous slice.
Clump/material and other object adapters, Decress/Incress composition,
start/end color bias draws, general particle simulation and original-game
visual acceptance remain open. Particle lifetimes, emission caps,
distributions and RNG are still bounded approximations; this is not
particle or combat parity, and no parity todo is closed.

### EFT clump material colors (partial implementation)

The original Clump constructor `0x00608110` exposes its color interface
at object `+0x24` (QI branch `0x00608b8d`, vtable `0x0084b36c`).
SetTotal uses the no-op `0x0040f890`; both flag values therefore have
identical clump behavior. Get `0x0060a470` reads cached byte RGBA at
object `+0x44..+0x47`. Set `0x0060a4a0` replaces those bytes, caps alpha
at **254**, and calls the backing model's color setter through vtable
offset `+0x18`.

The Clump EFT transform reader (`0x00608f00..0x006090a8`) accepts
integer and float properties using lowercase position, rotation and scale
axis suffixes. A native fixture substituting only the property lookup
confirmed mixed inputs, ignored uppercase aliases, zero position and
rotation defaults, and unit scale.

The property reader `0x00609098..0x0060913c` defaults authored
`Attr_Clump_Color_*` channels to 255 and stores their low bytes, rather
than saturating out-of-range integers. Targeted emulation substituting
property lookup confirmed fractional channels are truncated before
that byte conversion and `Attr_Dumy` checks positivity after the same
integer conversion. The decoder now matches both reads. Initial loading
also applies the 254 alpha cap (`0x00609738..0x0060974d`). The decoder preserves the raw
authored bytes; the combat runtime applies the cap before color tasks
capture the live color, including overlapping alpha-only tasks.

Backing model setter `0x00666210` calls `0x006618c0`, which traverses
clump atomics with callback `0x00661880`. The callback enables geometry
material-color modulation when textured and replaces every material's
packed RGBA. It does not multiply the previous material color or alter
the authored blend mode. Runtime colors now reach nested static and
skinned effect meshes through instance-local renderer overrides,
retaining texture and vertex colors and leaving shared material
definitions unchanged. Reduced-alpha overrides retain additive
blending instead of switching additive effects to ordinary alpha blend.

The existing world-object blend helper now shares its transactional
RGBA application with EFT clumps. Its world-object entry point still
rejects skinned/animated models; only the EFT entry point admits supported
skinned meshes. Skin color overrides survive render-object recreation
and vertex updates. Rejected writes roll back earlier static and skin
meshes rather than leaving a partially recolored effect. Explicit
runtime restart reapplies base color immediately, and releasing an
instance clears overrides before its clump pool slot can be reused.
Unsupported layouts/renderers remain explicitly gated with warnings.

An owned-asset regression recursively inventories clump references in
all 499 EFT files and loads every reference that resolves using the
current direct-path and `HY/<leaf>/<leaf>` fallback. There are **175
distinct references, of which 48 resolve** in this unpacked corpus.
All 48 accept the color adapter, including skinned `HY/OQ18/OQ18`.
The other 127 references are not validated models: distinguishing
unused definitions, missing unpacked resources and native resource
search-path differences is tracked separately in
`p121-eft-clump-resource-coverage`.

Validation passes 141 combat/object-blend unit and owned-model tests,
12 EFT decoder/corpus tests (499 original files), 31 engine mesh/material
tests, five combat E2E tests, and the game build. Two additional renderer
tests pass with the actual Vulkan loader/ICD, including per-instance
RGBA at alpha 254/127/0, retained additive blending, unchanged shared
materials, clearing overrides and queued-frame resource lifetimes.

Native replay preparation resets the existing clump
(`0x006296ca..0x006296d2` → `0x006099e0`). Reset writes the authored
color to the backing model, but leaves the getter's cached bytes
unchanged. Executing Reset and Get in both originals with graphics
calls substituted produced authored model RGBA `[200, 150, 100, 254]`
and retained getter RGBA `[20, 40, 80, 40]`. Yaobow preserves this
distinction when the same effect instance restarts: the model displays
the authored tint until the next color write or drain update, while the
next task captures the previous cached color. Hard stop clears task
playback, not the cached color (`0x00639af3` → `0x00629910`). The cache
returns the same root and prepares its objects instead of constructing
new ones (`0x0062c0d3..0x0062c120`, `0x006296ca..0x006296d2`).
Same-name entries are inserted after earlier releases (`0x0062ca90`)
and retrieved from the first match (`0x0062d100`). The `H_TM06.2`
regression releases two copies with different nested clump colors and
reacquires them in release order in a different scene. Their draw
resources still start with authored tint. Live visual parity remains
unverified.

### EFT dummy clumps and refined resource coverage (partial implementation)

The original Clump loader checks the effect manager's byte `+1` at
`0x00608e77..0x00608e81`. Normal manager initialization clears that byte
at `0x00635978`. In that mode, a positive integer `Attr_Dumy` causes
`0x00608e83..0x00608eaf` to set object byte `+5` and return success
without loading the model or the remaining clump properties. The
property-name pointer is at `0x008bf57c`; the spelling really is
`Attr_Dumy`.

Base construction `0x0063cf20` initializes loaded byte `+4` to zero.
The early dummy return leaves it clear. Clump reset `0x006099e4`,
color getter `0x0060a470` and color setter `0x0060a4a0` all check this
loaded flag before accessing the backing model. These are unloaded
preview objects, not missing gameplay actors that should be resolved
through `PALActor`.

The decoder now preserves the positive-only dummy flag, and the combat
player skips model acquisition and pool allocation for dummy clumps.
Object slots are retained so surviving task bindings keep their original
indices. This also suppresses preview models whose files exist: original
`H_078.eft` references an available
`HY/JQ02/JQ02` dummy, which previously could become an extra rendered
model. An owned-asset regression plays it through the real asset loader,
effect player and scene loading/update lifecycle and checks that no
`eft_JQ02` entity is created. Original `OM03.eft` provides the non-dummy
control, which still creates and updates its model.

Normal gameplay also excludes dummy-bound tasks. At `0x00629100` native
task preparation resolves the bound object's slot and calls vtable `+8`.
For Clump, this is `0x0041aef0`, which reads the dummy byte at `+5`.
A positive result jumps to `0x00629324`, clears the runtime task
pointer and advances to the next authored entry without insertion.
A two-case native emulation using the original Clump vtable confirmed
that a dummy takes this skip branch while a regular clump reaches task
construction at `0x00629119`. Task-group insertion at `0x005ec010`
links each inserted task to the previous member of the group, not the
previous authored entry.

The binder calls the inserted task's vtable `+0x2c` at `0x006292be`.
`ChangeColorTask`, `DecressTask`, `PlayEffectTask`, `RevoluteTask`,
`RotateTask`, `ScaleTask`, `TrackTask`, `PositionTask` and `WobbleTask`
read `Attr_Inherit_Pre_Task` into the flag at `+0x3d`. Targeted
emulation of all nine flag readers with property lookup substituted
confirmed a zero default and a positivity check after integer
conversion: `0.75` is off and `1.75` is on. The decoder uses the
same conversion.
The shared handler at `0x0063f170` then copies only wait mode, wait time
and expectation (`+0x0c/+0x10/+0x14`) from the predecessor at `+0x30`.
The first admitted task keeps its own timing; later tasks inherit the
predecessor's effective timing, so consecutive flags cascade. Dummy tasks
do not participate, and motion parameters are not copied. Emulating the
handler with a first flagged task and a two-task chain confirmed the
copies and left an unrelated task field unchanged.

The decoded effect now supplies effective timings to combat and nominal
estimates, while preserving the authored properties in the raw tree.
The estimates skip dummy bindings, just as combat does. All 10,279
authored flags in the 499 shipped EFTs, including nested effects, are
zero; the regression uses a synthetic tree rather than claiming an
observed gameplay difference.

Yaobow now removes dummy-bound tasks before allocating task clocks or
estimating runtime duration. In CA1, CA2 and CA49 the excluded `ShowObj`
tasks were the only indefinite tasks; the surviving camera tasks now
retire through the normal completion polls instead of the estimated
timeout. A shipped-asset regression checks all three release their ATB
hold after task-group teardown while the non-dummy CA50 ground camera
keeps running. Emulating the original world manager's `0x0053c5f0`
callback up to event dispatch confirmed that `combat_start` requires
both words of the intro handle to match and reason 0.
This establishes the task admission and retirement path offline, not
frame-for-frame camera or ATB timing in a live original run.

This refines the previous section's unclassified resource count. Across
the 499 decoded EFTs there are 615 playback-bound clump occurrences,
including 184 dummies. The 175 distinct filenames comprise 125
dummy-only references and 50 references also used by runtime clumps.
Of the previously reported 127 unresolved names, **123 are dummy-only**.
The other four are genuine non-dummy references:

| Effect | Unresolved clump |
| --- | --- |
| `H_215` | `HY/JL_1/JL_Z01` |
| `H_216` | `HY/JL_2/JL_Z02` |
| `H_217` | `HY/JL_3/JL_Z03` |
| `H_218` | `HY/JL_4/JL_Z04` |

The material regression now inventories runtime references only and
validates all **46 resolvable runtime clumps out of 50 references**.
The earlier 48-model check additionally included two dummy-only
references with existing files. The four paths above do not resolve
in the current mounted VFS. The four scripts are present in `Effect.cpk`,
but no `JL_` clump paths were found in the top-level game CPKs. A scan
of 1,433 candidate packed tables, scripts and effect files found no
literal references to the four effect names; neither did the unpacked
executable. This does not exclude computed names or other releases.

The original clump reader splits `Attr_Clump_FileName` at its last
backslash and prefixes its directory with `gamedata\effect\clump\`
(`0x0060939f`–`0x0060949f`). The model loader appends `.dff` and
opens that path (`0x00665116`–`0x00665158`). On failure it returns
null; the reader deletes the model wrapper, clears its pointer at
`+0x48`, and returns false (`0x0060950a`–`0x006095c9`). There is no
alternate model lookup on that path. Combat's EFT loader likewise
does not substitute a model from a different directory with the same
filename or strip an authored suffix before appending `.dff`. The
clump corpus check uses that runtime loader. The object factory
propagates the failed reader (`0x0063daaa..0x0063dab8`); root preparation stops
and clears objects created before the failure (`0x00628e36`,
`0x0062953a..0x0062957f`). Registration returns an empty handle
(`0x00630353..0x0063037e`). Combat likewise rejects these four root
registrations and recycles acquired clump slots without publishing
an active root. No substitute clump was added. When the four effects
are reached in the running original remains unverified.

An embedded `EffectObject` prepares its child during the enclosing
object walk. Its reader (`0x0060f6a0`, virtual slot `+0x3c` at
`0x0084b6f4`) calls child preparation at `0x0060f883`. If preparation
fails, the reader destroys the child, clears its pointer, and returns
false (`0x0060f888..0x0060f8a8`). Both original builds take this same
path, so a missing required clump in a decoded child rejects the
enclosing registration, not just the child's mesh. Combat propagates
that failure through the enclosing wrappers and recycles acquired
clump slots at each level. Quad entities are only added to the battle
scene after the entire effect tree has prepared successfully, so a
failed build leaves no hidden quad entities behind.
The same reader also rejects a wrapper with no child node: the
index-zero lookup returns null (`0x005f5040`, called at `0x0060f858`),
and `0x0060f86b` branches to the same teardown. A wrapper with no
decoded child likewise cannot register in combat. The child parser
checks that first node's tag against `Effect` case-insensitively
(`0x006288d4..0x006288f1`); it does not search for a sibling with the
right tag. The decoder uses the same admission rule.

The clump loader opens and decodes each admitted model independently
(`0x0066514b` → `0x006612b0`, including the open and decode calls at
`0x00661350` and `0x00661376` in both builds). It has no four-instance
per-file limit. Combat reuses idle clump slots, but now loads another
model if every existing slot is busy, rather than playing a meshless
copy after the fourth overlap.

Validation passes 142 combat/object-blend tests, 13 EFT decoder/corpus
tests covering all 499 files, five combat E2E tests, the game build and
targeted format/whitespace checks. Dummy flags absent, negative, zero
and positive are covered. This establishes loader suppression, not
full dummy task/lifecycle or visual parity; no running-original visual
comparison was performed and no parity todo is closed.

### EFT common task timing fields

The EFT task loader (`0x00628f48..0x00628fda`) defaults Wait Mode,
Wait Time and Expect Time to zero. It truncates float modes and
accepts signed integer and float times. Task setup (`0x005ebdd0`)
copies the three values without clamping. Targeted emulation of the
reader and readiness predicate (`0x005ebea0`) demonstrated that
omitted mode never starts, while a mode-2 task with negative wait
is ready at clock zero. The typed decoder now preserves these
defaults and conversions without changing scheduling predicates.

The shared native integer accessor (`0x005f3510`, conversion helper
`0x0067441c`) truncates float inputs to a signed 64-bit integer before
returning its low 32 bits. Direct emulation confirmed that `2^31`
becomes `i32::MIN`, `2^32 + 512` becomes 512, and nonfinite or
64-bit-overflowing inputs return zero (the low bits of x87's integer
indefinite). Yaobow reproduces this instead of saturating at 32 bits.

### EFT Position facing and authored bias

The Position reader at `0x00625780` treats both facing and rollback flags
as positive-only. It loads `Attr_Task_Position_Rot_Fixed_{x,y,z}` and
the `Attr_Task_Position_Pos_Bias_{x,y,z}` and
`Attr_Task_Position_Rot_Bias_{x,y,z}` vectors. The decoder preserves
these values. Combat playback applies the sampled absolute destination
and supports facing rotation on EffectObjects and Clumps.

Targeted emulation of the reader substituted property lookup and returned
zero from bias sampling while recording its inputs. This confirmed exact
lowercase axis keys, zero defaults, signed integer/float conversion for
the vectors and timing fields, and positivity after integer conversion
for Result, Face_Target, Add_Vel and Rollback. The typed decoder now
matches these reads; bias sampling and task phase behavior are unchanged.

The reader samples position bias on X/Y/Z only in absolute mode and
rotation bias on X/Y/Z regardless of mode or facing. It uses
`0x0063c160` with bounds `[-bias, bias]`, even for zero-width axes.
This is not the CRT rollback timing stream: the singleton at
`0x00939e94` uses `state = state * 0x472e396d + 12345` (wrapping)
and normalizes its low 16 bits by `65536`. Native emulation starting from
seed 1 gave `-0.52386474609375` for width 3, then advanced to
`0xaa1d21e7` on a zero-width draw. The EFT manager allocates the
singleton at `0x00635247` with seed zero, selecting its time-based
fallback at `0x00675102`. The only direct native consumers of
`0x0063c160` are the six draws in the Position reader. Root preparation
rebuilds the task group on both reused and new roots (`0x00629716` and
`0x00629591` → `0x00628ec0`), and prepares nested objects before binding
the containing group's tasks. The combat player samples in the same
order on build and reprepare. Movement and Stop share that sampled
destination until the next bind. Offline regression covers two
preparations against native samples, including skipped relative
position-bias draws and consumed zero-width rotation draws. Unsupported
field EFT playback is not modeled in this stream.

Facing queries the object's `MoveToTargetTask` capability. Start
publishes the captured destination in absolute mode or velocity times
100 in relative mode, then the sampled fixed rotation and an enable flag.
Relative updates republish the velocity-based target. Of the 220 positive
facing flags in the shipped scripts, 203 bind to EffectObject, 16 to
ClumpObject and one to CameraObject. A flag does not imply that its object
supports the capability.

EffectObject exposes this interface at object `+0x30`, vtable
`0x0084b644`. Its setters at `0x006103c0` and `0x00610400` store the
target and fixed rotation. Enabling it (`0x00610420`) builds a local
basis from target minus current local position, then applies the
fixed rotations about the original frame axes X, Y and Z
(`0x00661cd0`). The Euler result overwrites live rotation via the
same setter as RotateTask. Relative Position republishes after motion
and skips hold-only ticks; absolute Position publishes only at Start.
Stop does not clear the rotation. The regression compares both startup
paths with the original adapter emulated using a minimal frame and
substituted RenderWare normalization and matrix callbacks. It also
checks the yaw reaching the nested player and relative refacing.
Clump exposes the same capability at `+0x38`, vtable `0x0084b31c`.
The basis builder (`0x0060a7a0`) reads the model's local position at
`+0xac` and invokes the same Euler conversion before writing absolute
rotation. The model writer (`0x00665990`) rebuilds all three Euler axes;
Yaobow no longer discards Clump pitch and roll at mesh publication.
The first ice Clump in `H_XS001`, using bias seed 1, wrote
`(193.36305, 272.659, 180)` in adapter emulation with substituted
RenderWare callbacks. A shipped-asset regression checks the forward
axis on the scene entity at Start and after the absolute position snap.
Camera's query (`0x006063d0`) returns no interface, including for the
flagged task in `H_TY04.1`, so the flag leaves Camera facing unchanged.

The Clump RotateTask adapter (`0x0060a150`) forwards relative and
absolute writes to the model setter (`0x00665990`), also used by
construction and reset. It stores each axis as a float before testing
the upper and lower wrap branches; those branches use the stored
float reciprocal of 360 and a truncated integer turn count. Exact
positive 360 is left intact and negative full turns can also produce
360. With starting Euler angles `(350, 5, -360)`, the native setter
then adds `(20, -25, 0)` to produce `(10, 340, 360)`. Combat retains
that wrapped state before a later task captures it, instead of
deferring normalization until rendering. The regression covers a
relative write, an absolute task's subsequent interpolation, and
its final Stop write.

Billboard (`0x6052d0` / `0x605240`) and SequenceAnim (`0x615790` /
`0x615700`) expose only two ScaleTask channels. Native adapter
execution gave `(-2, 0.015625, 0)` after an absolute write with Z 14,
then `(-1, -0.015625, 0)` after adding `(1, -0.03125, -50)`.
The getters always return zero for Z; the setters never write it.
Combat keeps signed XY and zero Z across authored initialization,
task writes and restart. This does not alter quad width or height.

The standard particle RotateTask getter (`0x613620`) reads emitter
translation, not rotation. RotateTask Start calls it at `0x620a38`,
so absolute interpolation derives its delta from live position and
rollback restores that captured position as Euler angles. The setter
(`0x613740`) instead adds to or replaces the actual rotation, then
rebuilds the frame (`0x6466c0`). Native execution with translation
`(31, -41, 51)` returned that translation after both an absolute
angle write `(-2, 370, -725)` and an additive write `(1, -20, 5)`;
the stored angles became `(-1, 350, -720)`. Scale continues to read
and write its own signed XYZ channels.

Nested Clumps also inherit the complete parent frame. Group preparation
attaches the Clump's object frame to the group root (`0x006296fe`).
EffectObject attaches that child group root to its own frame on both
creation (`0x0060fb5f`) and playback (`0x0060fcea`). RenderWare's dirty
frame walk (`0x006aa2c8`, `0x006aa32a`) passes the child local matrix
followed by the parent world matrix to the row-vector multiply at
`0x0069aac0`, equivalent to `parent_world * child_local` in Yaobow.
Root and nested Clump meshes both use that composed matrix directly
rather than reconstructing the basis from yaw and componentwise scale.
The native model scale setter (`0x00665c80`) passed `(-2, 0.015625, 14)`
and `(1, 0, 1)` unchanged to the frame scale callback in emulation;
root Clumps no longer clamp these axes to `[0.05, 12]`. The Clump
ScaleTask adapter (`0x0060a1a0`) clamps each negative axis to zero
before invoking the model setter, for
both relative and absolute writes. A native adapter probe followed
a negative X write with `+0.25` and obtained X `0.25` from the stored
zero. Combat applies that clamp at writes, including the absolute
Stop snap, not to authored scale or while a task is holding.
The model stores an all-zero task scale but skips rebuilding the frame.
Emulation verified that repeated zero writes leave the frame untouched,
while Position (`0x00665800`) and Rotate (`0x00665990`) rebuild it
using the stored zero scale. Combat retains the last published local
scale for the source and for afterimage capture until a transform
write rebuilds it, while still composing it with the current parent.
A root regression checks a collapsed axis and scaling order under
nonuniform parent scale and model roll. A nested regression checks all three basis
vectors and translation under live parent pitch and roll, nonuniform
scale and child yaw. Expected values
come from emulating native frame attach and synchronization with a
substituted matrix multiply callback. Other nested renderable adapters
and live visual comparison remain open.

Cylinder uses the same full frame hierarchy. Its constructor attaches
each render atomic's frame under the cylinder frame (`0x006438ee`).
The Rotate, Scale and Position setters call `0x00643b90`, which
rebuilds that frame as row-vector `S * Rx * Ry * Rz * T`. Yaobow now
transforms the local cylinder vertices with the complete object frame
instead of folding yaw and X/Y scale into the mesh generator. This
preserves parent rotations and independently scales the two radial
axes. The regression compares mesh vertices under nested pitch, roll
and nonuniform scales with a native frame probe that substitutes the
RenderWare frame setters and executes the original attachment,
synchronization and scalar multiply. Cylinder tessellation, local
dimension bounds, UVs and materials are outside this transform change.

Combat `StripObject` now transforms its mesh through the complete parent
frame. Its native straight-strip setters (`0x00647410`, `0x00647460`,
`0x006474b0`) rebuild the local frame through `0x00647bb0`. The default
order is scale, X/Y/Z rotation, then translation; positive `Attr_Strip_RS`
rotates first, then scales and translates. A native instruction probe
substituting the RenderWare frame calls verified both write orders.
The combat regression checks the resulting corners under nonuniform
local and inherited scales with a rotated and translated parent.
Of 1,442 shipped strip definitions, 1,253 are embedded, 199 have a
nonuniform authored ancestor, and 18 set `Attr_Strip_RS`, including
both selected strips in H_168.

The Strip reader (`0x00617e47..0x00618368`) accepts integer and float
dimensions, transforms and radii, and reads lowercase transform suffixes.
With only property lookup substituted, native probes confirmed zero
defaults for size, scale and RGBA, low-byte color storage, and cylinder
defaults of enabled, bottom radius 10 and top radius 5. The creator and
additive flags, and render-last (`0x006184c6`), require a positive
converted integer. This describes decoding; the later native alpha cap
at mesh initialization is separate.

The constructor checks its resolved texture at `0x006185d7..0x006185eb`
before initializing the atlas or entering either mesh branch. A native
probe with preloaded texture and creator locals confirmed that a null
texture exits for either creator, and that cylinder geometry takes
precedence when both creators are enabled without an atlas. Combat Strip
no longer substitutes a glow texture or advances an unresolved atlas.

The static straight branch calls the common quad constructor at
`0x006188ae` and does not use `Straight_Face_Numb` for subdivision.
The native constructor writes one XY quad at the authored dimensions;
positive `Attr_Center` (the default) centers it, otherwise the bottom
edge stays at local Y=0. `FlipUV` transposes U and V (`0x006475c0`);
the cull setter (`0x00647680`) maps `0` and unrecognized values to
two-sided, `1` to front culling, and `2` to back culling. A native
probe with graphics allocation substituted captured the four
vertices, two triangles, flipped UVs and cull-state values. Combat
uses that winding and origin without clamping dimensions. The corpus
has 100 bottom-anchored definitions, six flipped and 23 back-culled.

The cylindrical Strip creator is separate from `CylinderObject`.
Its centerline builder (`0x006482c0`) emits `borders * loops` points:
the angle starts at zero for each turn and steps by `2*pi / borders`,
while Y advances by `height / loops / borders` before each point, without
resetting between turns. Radius interpolates from bottom to top at the
current Y. The mesh writer (`0x00647ee0`) puts a pair of vertices at
`Y +/- width/2` on each point and connects adjacent pairs only, with no
extra endpoint or closing segment. UVs progress from 0 to 1 across the
entire centerline and are transposed by `FlipUV`. The straight creator's
center and cull controls do not apply. Both constructors cap initial alpha
at 254 (cylindrical `0x00618805..0x0061881c`, straight
`0x006188cb..0x006188db`) before saving the color restored on replay
(`0x00618965..0x0061896e`, `0x00618a6e..0x00618a83`). The common
Strip color setter (`0x00619340`) independently caps alpha at 254 on
task writes. RGB and lower alpha bytes are unchanged. Of the 1,442
authored Strip definitions, 832 specify alpha 255. The shipped EFF15
item-cast fixture covers the cap when loading and reacquiring the root.

Offline native execution with the graphics allocation substituted
captured positions, UVs, and winding for a two-turn tapered ribbon.
The writer rejected nonpositive width and fewer than two points.
Combat matches the native geometry and rejects oversized ribbons rather
than reducing their authored counts. All 1,442 shipped definitions
explicitly disable the cylinder creator, so the regression uses native
captures from synthetic inputs.

The one authored straight-atlas strip (`H_B06_X02.1`) uses the same
quad with a rotating UV rectangle. Its `renying.1.dds` is 256 by 256
with 64-by-64 cells at 10 fps. Initialization (`0x0061860c`) starts
at column zero of the bottom row. While visible, each update
(`0x00618c80`) advances at most one cell, discarding excess time and
wrapping from right to left and upward through the rows. Unlike
SequenceAnim, reset (`0x00618a60`) restores the first cell but retains
partial elapsed time. An offline native update/reset probe and a
combat mesh regression using the shipped EFT and DDS confirmed these
behaviors. Like same-instance restart, named released-root reuse
rewinds the cell but preserves the partial clock. The shipped
`H_B06_X02.1` advances to cell one after a 62.5 ms update when the
released root already had 62.5 ms accumulated. The constructor keeps
signed truncated cell counts, including zero on an oversized axis, and
saves its initial UVs separately from stepped UVs. Both original builds
restore the saved rectangle at `0x00618b19..0x00618b62` without clearing
the clock. With an 11-by-33 atlas and 11-by-5 cells, the initial bottom
UV has bits `0x3f68ba2e` both initially and after wrapping in the 24-bit
mode established by RenderWare startup. In the CRT's 53-bit mode only,
the wrapped value differs by one bit. The stock 64-by-64 cells divide
evenly, so the signed-grid and UV rounding cases use synthetic inputs.
Live visual comparison remains open.

Combat `RumpShahdowTask` now loads the original defaults (0.5 seconds,
24 FPS, five copies) and preserves authored positive values without the
old upper clamps. A native reader probe (`0x006213a0`) confirmed that
negative life falls back, zero life is preserved, nonpositive FPS falls
back, and negative count becomes zero. The reader converts float counts
to integers before clamping (`40.75` gives 40; `0.75` gives zero), as
verified by emulation substituting property lookup. The capture clock
samples at most once, strictly after the interval (`0x00621910`), and
discards overshoot. In the 24-bit precision mode set by RenderWare,
elapsed bits `0x3c924925` plus delta bits `0x3d5b6db8` round to the
shipped 14 FPS interval, so both original builds wait. One float above
that delta captures. The 53-bit CRT mode captures at both deltas.
A task-binding audit found 409 shipped afterimage
tasks, of which 390 target StripObject, 12 Billboard, four Cylinder,
and three Clump. None enables CheckChange. The shaped clone renderer,
copy-age/color behavior, and clone cleanup are independent of the
sampling clock.

For supported clone types, `CheckChange` now uses the clone path rather
than projected glow. On the first due tick it captures unconditionally;
later due ticks reset the sampling clock and capture only when a source
RGB byte differs or an affine-frame component differs by at least the
stored `0.01` tolerance (`0x00621983..0x00621cf0`). Alpha and matrix
padding are ignored. Both original builds accepted either exact
threshold boundary and rejected sub-threshold motion. Existing copies
continue aging on skipped captures. No shipped binding enables the flag,
so verification uses synthetic input.

Combat now draws static straight-strip afterimages with the source
texture, UVs, cull mode and geometry. The task captures the current
world frame and color before later tasks can change them
(`0x00621e18..0x00621e9d`), recycles the oldest slot
(`0x006219b3`), and ages every copy, including the newborn, before
applying rank and lifetime alpha (`0x00621ea0..0x00621f73`). Both
original builds use the clone-list length for rank and round each
operation to 24-bit precision before truncating to a byte. A rank-zero
copy with initial alpha 100 and a 0.5-second lifetime publishes byte
32 at age bits `0x3eae147b`, not 31 as in 53-bit mode. Smooth stop
clears the cloned quads immediately, leaving the source to drain;
native destruction removes the clone objects (`0x00621800`). The
shipped H_168 regression checks world-fixed corners, byte alpha and
stop cleanup.

Natural completion runs one last update before destroying the copies.
The group poll calls the update virtual, checks elapsed time against
the authored duration, then invokes the finish virtual
(`0x005ec0f8..0x005ec129`). A native scheduler probe substituting those
two callbacks observed update only below the deadline, and update
then finish at and above it. The finish callback (`0x00621f90`)
detaches and unregisters the copies (`0x00622006`, `0x00622016`) in
the same poll, before the next draw. Yaobow clears the copy draws
and their keys without unregistering the source or neighboring draws.

Billboard copies are re-created from the source's authored object
properties (`0x00605740` → `0x0063d950`), not from its mutable draw
state. The afterimage task copies the parent-composed control frame
(`0x006049d0`), which holds the position but not the draw roll and XY
scale (`0x00605340`, `0x006052d0`). The native manager updates
registered billboard copies along with their source (`0x00631411`);
their draw frames face the current camera from the captured position
while using the copies' authored roll and scale. An emulated manager
pass dispatched both objects with independent scale fields, with the
draw callback substituted. A second probe executed the ordinary
facing path up to normalization with a substituted frame lookup and
confirmed that it subtracts the captured position from the current
eye. The combat regression moves the source and swings the camera
without a new sample, checking that the old copy turns in place.

Cylinder copies are constructed with the authored ring geometry
(`0x0060cb30` → `0x0063d950`). The capture getter `0x0060bd20` returns
the same frame that parents the cylinder's atomics. The registered
object update `0x0060c5c0` does not rebuild that frame; a native probe
left the sampled nonuniform basis and translation unchanged. All
four shipped bindings target a ten-segment, non-star `yzt.3` cylinder
in `H_B18_X02` or embedded `H_B18_X01_1`. The shipped regression
compares the full ring and UVs, then moves the source and verifies
that smooth stop clears the copy without clearing the source ring.

Clump afterimages load independent instances of the authored model
(`0x0060aa80` → `0x0063d950`). The capture getter `0x00608d70` returns
the model root, and the clone flag at `+0xa8` suppresses the skeletal
animation step (`0x00609d4d`). A native probe with substituted model
callbacks verified the captured frame survives update and the color
setter `0x0060a4a0` caps alpha at 254. The three shipped bindings are
`mx1`, `mx`, and `mx2` in nested `H_TM06.2`, all using `HY/SJ/SJ`.
Yaobow pools independent meshes and tint overrides for the copies
apart from the four-slot source pool. The shipped regression verifies
world-fixed placement, independent tint, smooth-stop visibility,
and slot reuse after release.

Clump models can also have a same-stem skeletal `.anm` companion.
Native preparation appends `.anm` (`0x008b4be4`) and tries it after
the required DFF (`0x006095cc..0x00609627`). A present clip is bound
to the model's HAnim hierarchy and sampled at time zero. All three
locally shipped companions are referenced by EFTs: the crane in
`M_011`, the butterfly in `H_213`, and the model in `OM03`.
The Clump's object update advances the source, not its afterimages.
`ShowobjTask` sets the update flag and `HideobjTask` clears it
(`0x00609f00`, `0x00609f90`); draw suppression alone is a separate
flag. Reset seeks to zero (`0x00609a60`). Both original dumps, with
substituted HAnim callbacks, pass the full delta only below the
clip duration; at equality or beyond they seek to zero without
carrying overshoot. Yaobow samples these clips on the EFT clock,
not the scene clock. The asset regression checks independent
instances, actual bone poses, hide/resume, exact wrap and restart.
Rendered interpolation against a running original remains unverified.

All three companions use the type-1 interpolator (`0x00794270`).
Emulation in both dumps initialized the actual RenderWare square-root
table (`0x006947af..0x00694829`) and sampled one interior point on each
of 5,006 linked keyframe segments. Compared with a mathematical
shortest-arc interpolation reference, the normalized orientations
differed by at most 0.000009 degrees, and the translations by less than
0.000002 per component. The native quaternion components are not
bit-identical: its output is not normalized and the largest component
difference before normalization was about 0.00022. This comparison
does not check live rendering. Running the type-1 apply callback
(`0x00794150`) separately confirmed that it uses the raw quaternion:
the diagonal is one minus twice the sum of the other two squared
vector components. At the sampled points the normalized sampler
differed by up to about 0.00085 in a local matrix entry. EFT type-1
companions now publish that raw-matrix convention, using linear weights
at an absolute dot of at least 0.999 and spherical weights otherwise.
Asset-backed local-matrix fixtures from both dumps cover the positive
linear branch, a flipped-endpoint linear branch, and the spherical
branch. The spherical branch uses standard trigonometry rather than
the native approximation, and the shared scene-ticked armature sampler
is unchanged.

The generic model tick at `0x00609d41` resolves through vtable
`0x0084c8c0` to `0x006668d0` in both dumps. Its direct branches
are model UV advancement (`0x00664c80`) and optional model
animation/mixing (`0x005fbd60`). UV setup searches the source DFF for
a top-level `0x2b` dictionary (`0x00664a77`); none of the 51 locally
shipped effect clump DFFs has that chunk. The Clump-specific HAnim path
then uses the separate companion described above. No new CRT or
MT draw was found in the resolved model receiver itself; this does
not establish cross-class RNG parity through all backend callbacks.

Billboard, straight-strip, and Cylinder copies have independent draws
in Yaobow. The Billboard (`0x00605150`) and Strip (`0x00618e00`) draw
wrappers check group `DistanceClip` against the world origin of their
live or captured draw frame. Both Strip draw branches apply the gate.
The copy constructors forward the original group and manager
(`0x00605790..0x0060579c`, `0x006193f6..0x00619402`), as confirmed by
emulation up to the factory call. Combat tests each source and copy
independently without discarding capture history. Live visual
comparison remains open for all clone types.

Neither Strip draw branch (`0x00618e00`) nor the Cylinder draw
wrapper (`0x0060c690`) excludes source geometry based on alpha.
Emulation at bytes 0, 1, and 255 reached the render boundary for both
Strip branches and Cylinder when shown, but not when hidden. Combat
preserves alpha in the vertices while still applying the independent
visibility and distance gates.

The original does not sort billboard, strip or cylinder copies by
camera distance or age.
The source is registered during effect-group preparation
(`0x00628e57`, `0x0062969b` / `0x006296dd`); task Start registers the preallocated
copies in slot order (`0x006218c6..0x00621900`). Registration appends
to the selected draw list (`0x00632aa0`), and the draw pass walks each
list from its head (`0x00631760`). Recycling only changes the task's
fade-rank vector (`0x006219b3` onward), not the manager's draw list.
The ordinary class passes run the direct Clump list before Billboard,
Strip and Cylinder, in that order. `Attr_Render_Last` routes an object to a
shared final list before class dispatch (`0x0062f686`), so classes are
interleaved there by registration order. The Billboard and Strip
readers default this flag on and enable it only for a positive value
(`0x00604dce..0x00604e01`, `0x006184c6..0x006184f6`);
the root `H_168` trail's `tdt` source explicitly sets it to 1.
Both ordinary and final lists draw inside the same fog-disabled
effect pass; the ordinary effect list is not ordinary scene
transparency.

An emulated append and draw pass substituted the allocator and draw
callbacks. In both the ordinary Strip list and the shared final list,
it produced `source → unrelated source → slot 0 → slot 1` for objects
registered in that sequence, then confirmed the class-pass order
above. Yaobow's Clump, Thunder, Billboard, SequenceAnim, Strip,
Cylinder, DynamicStrip, and particle draws use a Vulkan
pass/registration key.
Bounded field strips and dust cylinders share the field player's
registration sequence. H_168 sources enter the final pass at activation;
afterimage slots append in slot order when the task starts. A recycled
sample changes fade rank without changing its slot's draw key. The H_077
dust cylinder uses the ordinary Cylinder pass, before regular particles.
The source receives its key during instance
construction; the copies receive theirs at task Start and retain them
as the samples recycle. Regressions verify that other classes can draw
between a trail's source and copies in the shared final list without
changing the depth sort for ordinary scene transparency.
Loaded Clumps in active field and battle groups normally take a
different route. Their Show adapter (`0x00609f00`) calls the group
virtual `+0x1c`. Field (`0x004bfbd0`) and battle (`0x0053dc10`) both
register the model with the live world via `0x006608e0`. When that
succeeds and world membership is present (`0x006b5780`), Show disables
only the direct Clump draw. Hide removes the model from the world
(`0x00609ff6..0x0060a00a`). The base group declines world registration;
it retains the direct draw. Clump afterimage slots inherit the group
and run the same Show adapter at task Start (`0x0060aae2`,
`0x006218c6..0x006218ee`).

World atomics enter the group's queue through `0x0065ed50`, keyed by
squared distance from the active camera to the transformed atomic
sphere center (`0x0065ef90`). The group drains that queue after
Cylinder and before DynamicStrip (`0x00631866` → `0x00631a67`).
Executing the drain in both dumps, with render callbacks intercepted,
submitted squared distances 25, 9, then 4 and emptied the queue.
Yaobow keeps loaded Clumps and their copies in that pass, using their
DFF sphere centers and registration as a deterministic tie breaker.
This models the order within the EFT pass, not RenderWare's world
visibility or equal-distance order for larger queues. Live mixed
field/battle ordering remains unverified.

Nested models and quads participate in the same global lists.
`EffectObject` attaches the child group to the parent manager and
prepares it during wrapper initialization (`0x0060f86e..0x0060f883`).
The separate wrapper list at manager `+0xd4` invokes `0x0060fc00`
before the global lists (`0x0062f55e..0x0062f566`), but the wrapper
does not recursively draw a second copy of the child lists: its
call at `0x0060fc77` ends at the no-op `0x0057a850`.

The wrapper reset callback (`0x0060f930`), not Play, resets and prepares
the child (`0x0060f9a5..0x0060f9d4`). Play (`0x0060fc90`) prepares
only if no task runtime exists, then activates it through `0x00629880`.
Executing Play with a Cylinder callback confirmed that an already-prepared
child activates without another preparation, while a stopped child
prepares before activation. Group reset unregisters source objects
(`0x00629b3e`); preparation appends them again (`0x0062969b`,
`0x006296dd`). Combat keeps the prepared source key on the first Play
and assigns fresh keys on replay after Stop or finite loop retirement.
The child starts ahead of its later sibling, then moves behind it on
replay and ahead of its new copies.

Cylinder's constructor calls the common initializer, which clears
the final-list byte at `+0x08` (`0x0060b1ef`, `0x0063cf30`). Its
vtable at `0x0084b4e8` uses the common getter `0x00605db0`; the
Cylinder reader does not set that byte. Its ordinary list is at
manager `+0x8c` (`0x0062f7d8`) and is drawn immediately after Strip
(`0x00631828..0x00631863`). Yaobow keeps each captured ring in that
ordinary EFT pass, with a draw key assigned at task Start. The same
fog-disabled material is used for the source ring and its copies.
The Cylinder draw wrapper (`0x0060c690`) tests the world origin of
the ring frame against the group's `DistanceClip` setting. The copy
constructor forwards the source group and manager (`0x0060cb80..0x0060cb8c`),
so source and copies test independently at their live or captured
origins. An emulated constructor call and five paired draw cases
confirmed the inherited group, inclusive cutoff, and independent
admission. Combat clips those draws at submission without clearing
the captured history or changing the draw keys.

Clump also uses the common final-list getter and zero-initializing
constructor (`0x0084b3a8`, `0x00608130`, `0x0063cf30`). The ordinary
Clump list registers at manager `+0xa4` (`0x0062f744`) and is the
first list drawn (`0x00631770`). Its virtual draw `0x00609df0` submits
the model, not a single geometry subset. Yaobow assigns one
registration to every draw of a model instance, preserving its
material blend and depth state while moving even opaque or cutout
subsets into the ordered, fog-disabled EFT pass. The shipped Clump
test checks that pooled source and copy draws get fresh registrations
when reused.

Thunder and DynamicStrip use the common zero-initialized final-list
flag (`0x00619d81`, `0x0060d380`) and neither reads `Attr_Render_Last`.
The ordinary Thunder list registers at manager `+0x5c` and draws
before Billboard (`0x0062f8ec`, `0x006317b0`); the DynamicStrip list
registers at `+0x50` and draws after Cylinder and a separate
manager render hook (`0x0062f8c3`, `0x00631866..0x00631886`). Yaobow
preserves the DynamicStrip draw key when replacing its mesh during
trail growth so the effect does not move in the draw list.

The particle reader defaults `Attr_Render_BeforeClump` to zero and
sets the alternate-list byte at `+0x09` only for a positive integer
(`0x0061303f..0x0061306d`). Despite the name, the main traversal draws
the alternate list at manager `+0x98` after SequenceAnim and before
Strip (`0x0062f6af..0x0062f6bc`, `0x00631807..0x00631843`). Unflagged
particles join `+0xb0`, which draws after DynamicStrip but before the
shared final list (`0x0062f776`, `0x00631886..0x006318e8`). This routing
is independent of point-versus-PTank geometry. The manager's separate
call at `0x00631866` uses `+0xac` rather than either particle list.

### EFT Thunder geometry refresh

The Thunder reader passes the resolved texture to `0x006495d0`;
if both lookups fail, initialization exits before creating either
frame. Native constructor/update emulation with frame operations
substituted confirmed that a missing texture keeps elapsed time at
zero, while a valid texture creates two frames and advances the clock.
Combat does not allocate a fallback mesh, advance the clock or apply
the smooth fade for a missing texture, so it cannot consume draw-phase
CRT samples. All three texture references across the 47 shipped
Thunder objects resolve in the extracted tree.

Thunder's color reader defaults to `[255, 255, 255, 180]` and stores
the low byte of each integer result (`0x0061b08f..0x0061b147`).
`Attr_Thunder_AlphaBlend` defaults to zero; only a positive integer
result selects additive blending (`0x0061abbf..0x0061abfa`,
`0x00649a04..0x00649a36`). Probes using the native accessor with
property lookup substituted confirmed the defaults, signed blend
gate after float truncation, and color-byte wrapping. All 47 shipped
records explicitly author alpha and set the blend flag to 0 or 1.

The Thunder reader defaults `Attr_Thunder_Fps` to zero (`0x0061ad87`).
The numeric reader (`0x0061abf0..0x0061b09d`) accepts integer and float
values for transforms, target coordinates, FPS, and ribbon dimensions.
It reads lowercase axis suffixes. A native fixture substituting only the
property lookup confirmed those keys, unit scale, zero defaults for other
numeric fields, and the positivity test after integer conversion for local
model, target lock, and gradual width/range.
Initialization (`0x006495e8`) stores `1/fps` for positive rates and
zero otherwise. The timer adds the update delta to stored f32 elapsed
in the 24-bit precision mode set by RenderWare startup. At or above
the interval it resets to zero, discarding overshoot (`0x00649760`).
Both original builds reset from elapsed bits `0x3b4ccccd` and delta
bits `0x3cb33333` at 40 FPS, but not one float below that delta. A
matching 30 FPS boundary also distinguishes the startup mode from
the CRT's 53-bit mode. The shipped `H_188` regression exercises the
40 FPS case through nested playback and verifies that the shared CRT
advances only when the draw refreshes. The draw regenerates bolt
geometry only when the stored timer is strictly between
`-0.0001f32` and `0.0001f32` (`0x00649790`).
An empty bolt does not bypass this gate. Native emulation exercised
30/40 FPS, sub-unit and zero rates, long frames, and the epsilon boundary,
stopping before geometry on either branch.

The rebuild (`0x00649e80`) consumes process-wide CRT draws according to
authored section dimensions, gradual flags, and endpoint lock; equal bounds
can still consume draws. The shipped corpus has 47 Thunder records in 15
assets, all at 30 or 40 FPS with size gradual enabled; none enables
sampling. `Attr_Thunder_MinRange` and `Attr_Thunder_MaxRange`, not the
legacy `Attr_Thunder_Range` property, feed this routine. Yaobow now follows
the timer gate and builds paired ribbon edges along the endpoint axis, with
sampled section heights, authored width taper and range jitter, and full
texture UVs on each quad (`0x0064984b..0x006499bb`). Unicorn fixtures ran
the native unsampled row builder with a preallocated vector and the real CRT.
Five fixtures match Rust row counts, selected coordinates, and final CRT
state, including reversed ranges, equal ranges, and locked/unlocked ends.
The gradual-width loop (`0x0064a193..0x0064a1e6`) divides the width
difference by the segment count, then halves it. It rounds the
per-row offset before adding or subtracting it. Both originals with
runtime precision initialized publish final X edges of `-0.125` and
`0.125` for widths 0.25/0.75 over three segments, rather than the
wider-mode edge bits `0xbdffffff` and `0x3dffffff`.
The locked last row skips center jitter and gradual range draws; non-gradual
range still draws before that decision. In runtime precision, the row
builder multiplies the range span by the CRT draw before applying the
reciprocal and adding the minimum. Non-gradual width uses half the
reciprocal and half the minimum directly. Heights and the two gradual
range offsets also round before advancing the row. The original full
row builder, with a preallocated vector and seed 42, pins second-last
edge bits and final CRT state for locked and unlocked gradual range
and for locked non-gradual range. The center-lock branch checks strict
rounded bounds around the current Y (`0x0064a056..0x0064a09f`).
At length 2048, the final Y of 1024 is inside both bounds and consumes
no center draws; at length 4096, one bound rounds to Y 2048 itself,
so both native builds consume the two center draws despite target lock.
The gradual range pass still skips the final row based on the flag.
The native Thunder list traverses
registered objects FIFO (`0x006317b0..0x006317c9`). Yaobow advances timers in
EFT update, then visits visible bolts by draw key at the end of the battle
director tick, using the final camera and shared CRT. A mixed-frame
regression reverses active-instance order and verifies that a later
root's Scale task samples first, an earlier root's meshless particle
emitter samples second, and only then do the two bolts consume their
draw samples in registration order. Both ribbons and a following
script draw match the existing native ribbon fixture from the same
pre-draw CRT state. This does not establish order between sibling
wrappers, mixed field/battle ordering, or skipped renderer frames.

Thunder also checks distance before generating ribbon geometry. The group
reader enables `DistanceClip` for positive integers and defaults it on
(`0x00628cd5..0x00628d54`). The effect manager enables the test at boot
(`0x005b538f`, `0x00635964`) and uses the same Near/Far setting as scene
clipping: 1200 or 1800 (`0x005cc2f0`). `0x0061b6c0` tests the source
origin against the eye at draw time. `0x0063c180` admits the inclusive
3D squared-distance boundary after summing the Z and Y squares before X
at runtime precision. In both original executables the 1200-unit gate
admits `[1200, 0.25, 0]` but rejects `[1200, 0.25, 0.25]` and
`[1200, f32::from_bits(0x3e800001), 0]` relative to the eye. The object
timer runs independently.
Yaobow clips against the camera used for battle submission; a clipped bolt
leaves the shared stream untouched while its timer continues to run.

Thunder looks up its authored texture before initializing the ribbon
(`0x0061b1b6..0x0061b1f4`). A missing texture leaves the object unloaded
without rejecting its effect (`0x006495d0`, `0x0061b20a..0x0061b3af`).
All 47 shipped Thunder nodes refer to three Bolt textures, available as
DDS files in the local corpus. Yaobow keeps its texture candidate order
but opens each candidate only once, avoiding a second read or
decompression of a packed texture during effect preparation.

Thunder Hide/Show only toggles update and draw admission
(`0x0060e4a0`, `0x0060e480`). A native probe hid a bolt with an
elapsed refresh clock and two cached rows, then showed it and
reached the cached ribbon draw without a rebuild. Smooth stop stores
the initial alpha byte divided by `0.8_f32` (`0x0061aa40`). Each
visible update rounds the stored rate times the delta and the subtraction
before truncating back to a byte (`0x0061b590`). With RenderWare's
runtime precision initialized, native alpha 100 becomes 98, 96, 46
and 0 at f32 deltas 0.016, 0.016, 0.4 and 0.5 in both builds, without
changing RGB. The wider CRT mode instead gives 97, 94, 43 and 0.
A visible zero-alpha bolt still reaches the
refresh path and submits if it has at least two rows. Emulation of a
cached ribbon at `0x00649790` reached the vertex append with the
original color at alpha 0, 1, and 255, but not with a hidden ribbon or
one row. The Thunder reset callback (`0x0061b3d0`) also leaves the partial
refresh clock and cached world-space rows intact. A native probe ran
this reset with a seeded clock and two cached rows; only object state
such as transform and color was restored. Combat preserves the cache
through completion and restart of the same instance and on a named
released-root cache hit: the native cache returns the same object tree
(`0x0062c2e0`, `0x0062c0d3..0x0062c120`) and runs object reset during
preparation. Yaobow restores the gameplay-side clock and world-space
rows, not the previous scene's mesh. The shipped `H_188` fixture
checks the nested bolt after hard stop and reuse at a different anchor.
The next refresh replaces the rows and consumes CRT samples; a cache
miss starts with an empty ribbon and zero elapsed time.

Billboard, Clump, Cylinder, SequenceAnim and Strip use the same
visible-update byte fade. Native setup/update pairs are
`0x00604a00`/`0x00605080`, `0x00608dc0`/`0x00609c80`,
`0x0060bd70`/`0x0060c5c0`, `0x00614c90`/`0x00615490`, and
`0x00617d00`/`0x00618c80`. With color accessors substituted, all
five froze at 100 while hidden and reproduced the Thunder alpha
sequence without changing RGB. SequenceAnim also checks for a positive
stored period. With a resolved texture, setup stores `1 / FPS` (positive
infinity at zero authored FPS); failed texture lookup stores `-1.0`
instead. The shared fade leaves manager deadlines and particle and
ribbon tails unchanged.

Thunder also exposes a persistent translation channel (`0x0061b810`,
`0x0061b9c0`). Four consecutive absolute/additive writes in emulation
retained all three coordinates and passed them to the frame translation
call in `0x0064a690`, with RenderWare frame operations substituted.
Combat now uses the same persistent PositionTask path as other moving
emitters. No Thunder object in the 499 shipped EFTs binds a PositionTask;
the regression covers consecutive tasks and restart in a custom effect.

Thunder's frame rebuild (`0x0064a690`) clamps negative local scale
axes in storage. The ScaleTask adapter (`0x0061b840`) adds to or
replaces that vector before rebuilding. Native execution with graphics
calls substituted confirmed an absolute `(-2, 0.015625, 14)` followed
by relative `(1, 0, -15)` stores `(0, 0.015625, 14)` then
`(1, 0.015625, 0)`. Reset restores the clamped authored vector.
Combat mirrors this state so subsequent tasks see the clamped values;
parent scale remains signed.

All 47 shipped records set `Attr_Thunder_Local_Model`. In that mode
`0x00649b90..0x00649c41` reads the source from the RenderWare world matrix
and transforms the authored `Attr_Thunder_Target_{x,y,z}` through that
same matrix. It ignores the target name, and `Attr_Thunder_Lock_Target`
only affects ribbon generation, not endpoint resolution. A native fixture
with different modeling and world matrices verified the source and endpoint
with both lock values, substituting only the RenderWare point-transform
dispatch. Yaobow uses the live composed object frame for this branch.

Native world-ribbon setup (`0x00649b90`) uses the RenderWare rounded
square-root length and inverse-square-root normalization. It places the
midpoint using the first normalized axis, normalizes that axis again for
the basis, and measures the eye vector from the **source**, not the
midpoint. The basis columns are normalized axis-cross-eye, normalized
axis, and normalized eye vector. `0x0064a5d0` transforms the vector
then adds the midpoint separately. The scalar vector transform
(`0x00694130`) and both Windows SSE variants (`0x006ace00`, `0x006ad030`)
add the X and Y products before the Z product. The running
game's x87 control word (`0x007f`) rounds each squared-length, cross
product, midpoint, and scalar transform operation to 24 significand bits.
Both dumps agree on exact published vertices for the oblique fixture:
row 1 left Y is `0xbf756680`, not `0xbf7566c0` as under the CRT control
word. The fixture still produces eight rows and ends at RNG state
`0x0e834150`. A collinear eye collapses the ribbon rather than using a
fallback axis; zero length creates no rows and consumes no random draws.
Original-binary emulation checked non-axis, collinear, and zero-length
fixtures through setup, row generation, and world conversion. It used
preallocated row storage, substituted the RenderWare allocator and frame
lookups/updates, and skipped the zero-vector diagnostic after normalization.
The vector math, row builder, and CRT ran natively in emulation.

Nonlocal Thunder seeds its endpoint from the authored coordinates before
trying the group lookup at load (`0x0061ad71..0x0061ad82`). On each
admitted draw, however, the wrapper starts with a zero point, looks up the
live or static group binding, and overwrites the endpoint even on a miss
(`0x0061b63f..0x0061b697`). Both original builds passed two successive
target samples and then `[0, 0, 0]` on a miss to the geometry routine
with lookup and geometry dispatch substituted. Yaobow's group-backed
draws sample the bound `T1` actor before trying the static target list.
The geometry routine converts that endpoint through inverse object-world
followed by object-modeling, leaving the world-space source intact
(`0x00649bf8..0x00649c41`). With world translation `[100, 20, 30]` and
modeling translation `[10, 3, 4]`, both builds converted a resolved
`[112, 24, 46]` to `[22, 7, 20]` with frame retrieval substituted.
The generic inverse (`0x0069b370`) uses the unscaled
adjugate when its determinant is zero, not an identity transform or an
epsilon cutoff. It adds the Y and Z determinant products before X and
rounds the reciprocal before scaling cofactors. Windows initialization
installs the alias-safe matrix multiply `0x008412a0`, not RenderWare's
default multiply, for this in-place conversion. Both installed SSE
point transforms (`0x006acd80`, `0x006acfa0`) add the X product to the
translation before combining it with the Y/Z subtotal. An oblique
named-target fixture agreed in both dumps: `[0x41734964, 0x41a36128,
0xbfebacf0]` in the SSE paths, versus `[0x41734960, 0x41a3612a,
0xbfebad00]` with the scalar point fallback. In both originals the
earlier named point resolves to
`[22, 3, 4]` when the world X scale is zero and
`[201326592, 7, 20]` at X scale `2^-24`. Combat keeps those cases on the
same conversion path as noncollapsed frames. Other live group bindings,
nonzero sampling, process-wide draw order, and original-game visual
comparison remain open.

### EFT SequenceAnim atlas playback

`SequnceAnimObject` also reads `Attr_Render_Last`: the reader supplies
1 (`0x00614df1`, `0x00614e6c`) and enables the flag only when the
integer is positive (`0x00614e70..0x00614e92`). The ordinary pass
registers at manager list `+0x80` (`0x0062f895`) and draws after
Billboard but before Strip (`0x006317cb..0x00631843`). Yaobow uses this
ordinary pass order independently of source registration order and
includes SequenceAnim in the shared final list when the flag is on.

`Attr_Auto_AlphaBlend` also defaults to 1 and enables additive
blending only after positive integer conversion (`0x00614e05`).
The color channels default to 255 and keep the low byte of the
converted value (`0x0061500b..0x006150bc`). Native reader probes
with property lookup substituted verified that fractional flags
truncate before comparison and color channels wrap rather than clamp.

The geometry reader (`0x00614e95..0x00615015`) accepts integer and float
properties through `0x005f35b0`. It reads only uppercase `Position_X/Y/Z`
suffixes and lowercase `Rotate_x`. A probe substituting only the property
lookup confirmed exact keys, mixed numeric types, and defaults: 16 for
cell dimensions, 1 for scale, and 0 for position and roll. Both the
native reader and Yaobow pass zero, negative, and subpixel cell
dimensions through to atlas division.

The draw wrapper (`0x006155e0`, SequenceAnim vtable slot `0x0084b90c`)
checks the group `DistanceClip` flag against the world origin of the
sprite frame. Five original-binary emulation cases covered the
inclusive Near/Far cutoff, off-axis distance, and the disabled flag.
Combat applies the gate with the final battle camera; a clipped sprite
continues to advance its atlas.

Billboard (`0x00605150`) and SequenceAnim both submit through
`0x00642c10` → `0x00647a50` without inspecting vertex alpha.
Emulation at bytes 0, 1, and 255 reached the first graphics call for
both visible, enabled quads. Hidden objects and disabled builders did
not submit, and SequenceAnim still rejected a negative period. Combat
therefore does not apply an alpha cutoff to either source quad;
visibility, atlas admission, and distance clipping still apply.

The native `SequnceAnimObject` reader uses the integer property accessor
for FPS (default 60; floating values truncate) and defaults both cell
dimensions to 16 pixels. Texture size divided by cell size is truncated
for the row and column counts. UV increments use the actual cell/texture
ratios, so unused pixels at the atlas edge are not folded into each cell.
Playback starts at column zero of the bottom complete row.

With the original update and draw wrappers executed up to their first
post-gate instruction, periods `-1.0` and `0.0` rejected both paths
and positive infinity admitted both. Combat SequenceAnim therefore
does not allocate a placeholder or advance/fade when the atlas is
unresolved. A resolved atlas with authored zero FPS still draws its
initial cell and can fade. All 11 distinct authored SequenceAnim texture
paths in the extracted scripts resolve in the shipped texture tree.

The constructor loads FPS as a signed integer and rounds only the
reciprocal (`0x0061514c..0x00615156`). At 16,777,217 FPS the native
period has float bits `0x337fffff`, not `0x33800000` as when FPS is
first rounded to float. Combat retains the integer through period
calculation; a regression checks one cell advance at the native
boundary and no advance one float below it.

The object's update (`0x00615490`) only advances enabled playback. Like
the straight Strip update (`0x00618c80`), it stores and compares the
same elapsed sum in the 24-bit precision mode set by RenderWare startup
(`0x00841404`). Emulation in both builds advanced at the stock 10 FPS
period from elapsed bits `0x3c4ccccd` with delta bits `0x3db33333`,
but not one float below that delta. Leaving the original in the CRT's
53-bit mode delayed the middle case by one update. At or above the
period it advances exactly one cell and clears the accumulator,
discarding any excess time. Columns
increase; on wrap, the row decreases and wraps back to the bottom.
Reset (`0x00615360`) restores the initial cell, UVs, and elapsed time.
An emulated 100x80 atlas with 40x30 cells verified partial ticks, a
multi-period tick, hidden ticks, row order and reset with graphics calls
stubbed. The mesh regression checks the corresponding UV rectangles.

The constructor (`0x0061514c..0x006151ce`) and update use staged
single-precision UV math after RenderWare startup. In both original
builds, the Strip and SequenceAnim constructors round the grid division
before truncating: an 11-by-33 raster with cell sizes `0x406aaaab`
and `0x4096db6e` yields a 3-by-7 grid, not 2-by-6 as in 53-bit mode.
With 11-by-5 cells, initialization and wrap both give the bottom V
bound `0x3f68ba2e` because the cell origin rounds before the endpoint
addition. Reset republishes the initial cell; in the 24-bit mode it
does not require a separate UV formula. Native probes also
confirmed that an oversized cell produces zero complete cells on that
axis: a zero column count skips immediately to the next row, and a
zero row count keeps row -1 while the columns still advance. Combat
matches those UVs. The reader and common quad constructor also pass
through fractional, zero and negative cell dimensions. On an 11-by-33
raster, native initialization and stepping produced a 22-by-132 grid
for 0.5-by-0.25 cells, stayed on row -9 for -5-by-(-4) cells, and
produced collapsed UVs for zero dimensions. Combat preserves the authored
quad dimensions and the signed grid counts, including the sign of zero
in the UVs. All 72 shipped SequenceAnim records use widths and heights
of at least 32 pixels; these cases use synthetic inputs.

SequenceAnim uses only authored `Attr_SequenceAnim_Rotate_x` and the
X component of RotateTask. The adapter (`0x00615760`, getter
`0x006156d0`) replaces or adds that value and reports zero on Y/Z.
The upright frame writer (`0x006425e1`) applies it around the quad's
local Z axis, then scales the plane before composing the facing basis.
With scale `(2, 3)` and roll 90 degrees, an emulated camera-facing
frame wrote right `(0, 3, 0)` and up `(-2, 0, 0)` with RenderWare
math substituted. A combat mesh regression checks the resulting quad
corners and ignored Y/Z task channels. The 499 shipped EFTs contain
two bound nonzero-X SequenceAnim RotateTasks (`H_XS016`, `EFF22`);
the bound quads all have zero initial roll.

The SequenceAnim update dispatches to `0x00641fe0`. The positive integer
`Attr_SequenceAnim_AxisBillbord` flag selects world Y as the up axis;
otherwise the builder uses the camera frame's up vector. Both modes
derive the right vector from the chosen up axis crossed with the
direction from the quad to the camera eye. Non-axis mode then
orthogonalizes up against the eye direction and right vector. An
emulated update with an off-center quad and rolled camera confirmed both
bases with RenderWare vector/matrix calls substituted. Combat now uses
the resulting eye-relative basis instead of the screen-parallel camera
right vector.

The builder multiplies the inverse wrapper world matrix by its local
matrix (native row-vector order), yielding the inverse parent matrix.
It transforms facing directions through that inverse and normalizes
them in parent-local space. The quad's roll and X/Y scale apply before
the resulting basis is composed with the parent; scaling the world
billboard axes component-wise is not equivalent. A probe using the
original general inverse (`0x0069b370`) with a 90-degree parent roll
and parent scale `(2, 3, 4)` confirmed the local axes in both modes.
The combat mesh regression checks the resulting world-space center
and edges. Live comparison remains open.

`Attr_Center` defaults to 1 and is enabled only when its integer value
is positive. The shared native quad constructor (`0x006476b0`) centers
both axes in that mode. Otherwise, X stays centered and local Y runs
from zero to the full cell height. Emulation of the corner writer
confirmed both modes for an 8-by-6 cell, with unchanged UVs. The
bottom edge stays at the authored position after roll and scale.
All 72 SequenceAnim records in the local EFT corpus use centered
geometry: 30 set the flag explicitly and 42 omit it.

### EFT combat Cylinder geometry

All 1,017 Cylinder nodes in the 499-file local EFT corpus use the
non-star, 360-degree branch, with 3–30 authored sides. Combat now uses
the same uncapped quad layout as the native builder (`0x00642da0`):
separate top and bottom radii, authored height and side count, and no
seam snap. `Shrink_Size` does not affect the non-star radii. Geometry
is then transformed through the live composed object frame.

Targeted emulation of the builder, intercepting pair insertion,
confirmed that `Center` changes the Y extent from `[0, height]` to
`[-height/2, height/2]`. `FlipUV` swaps which axis follows the arc and
which spans the two rings, without swapping the texture dimensions
used for their half-texel offsets. For a 64×32 texture, the first
lower vertex changes from `(0.0078125, 1.015625)` to
`(1.0078125, 0.015625)`. A 180-degree probe ended at the opposite
radius, not at the first pair. Combat regressions use original
`H_082` (centered and flipped) and `H_090` (uncentered and unflipped,
height 500). The strict H_077 world-effect admission is unchanged.

The constructor passes the result of both texture lookups
(`0x0060c2ee`, `0x0060c311`) to the mesh builder even when it is null.
The builder binds a material texture only when present (`0x00643675`);
an instruction probe through `0x00642e4d` confirmed zero UV offsets
for null and `(0.0078125, 0.015625)` for a 64×32 raster in both
orientations. Combat now resolves Cylinder textures in both effect
directories and uses an untextured material with zero UV offsets on
a miss, rather than substituting a radial glow. All 30 distinct
authored Cylinder texture paths resolve in the local corpus. The
`H_082` and `H_090` regressions cover both the shipped lookup and a
substituted missing texture.

The unshipped star branch uses the same uncapped quad topology but
allocates four quads per authored side. The angular step is
`angle / (2 * sides)`, so the final pair is at twice the authored arc.
Odd pairs subtract `Shrink_Size` from both radii, including negative
results. UV progress runs from 0 to 2. Even upper vertices always
write `(0, progress)` with no half-texel offset; lower vertices and
odd upper vertices use the regular UV rules in either orientation.
Emulation captured the original pair stream for both UV modes and
a 195-degree arc; the mesh regression checks the odd/negative
radii, duplicate side edges, and the final pair at 390 degrees.

The Cylinder reader (`0x0060bde0`) defaults `Attr_Auto_AlphaBlend` to
1 and tests the converted integer for positivity. Native draw
(`0x00643a30`) uses `SRC_ALPHA / ONE` when positive and
`SRC_ALPHA / INV_SRC_ALPHA` otherwise, with depth test enabled,
depth writes disabled, no culling, and inherited fog. Emulation
captured both blend branches and their depth-state writes. In the
local corpus, 975 cylinders set the flag to 1, 29 set it to 0, and
13 omit it. Combat and the bounded world effect now use the same
material setup; the world effect still only admits its normal-alpha
variant. The combat mesh is not forced into the late-strip pass.

The transform reader (`0x0060c150..0x0060c2dc`) uses the numeric
float accessor for position, rotation and scale, with lowercase axis
suffixes. Native emulation with only property lookup substituted
confirmed mixed integer and float inputs, ignored uppercase aliases,
and defaults of zero for position and rotation and one for scale.

The reader packs the four authored `Vertex_Col` values into bytes
before calling `0x00642d70`. That setter caps alpha at 254 while
preserving RGB, and is also used by reset (`0x0060c4c0`) and the
ChangeColor adapter (`0x0060caf0`). The adapter reads the applied
bytes (`0x0060cab0`), and `Total` is a no-op. Combat applies the cap
before later tasks capture color and retains a nonzero one-byte
alpha rather than hiding the mesh early. Live-original presentation
comparison remains open.

### EFT DecressTask particle emission controls

Clean-room inspection of the owned `pal4_dump.exe` establishes that
`DecressTask` is not a generic object transparency fade:

- Reader `0x61d0c0` treats only positive `Attr_Task_Decress_Decress`
  values as enabled. Missing/nonpositive values force decrease false,
  increase false and time zero, ignoring the other authored properties.
  When enabled, increase also requires a positive value, and missing time
  defaults to 1.0; zero and negative times are not clamped. Native
  emulation with property lookup substituted confirmed that fractional
  flags truncate before comparison and integer durations retain their
  sign when converted to float.
- Startup `0x61d070` queries the target's `DecressTask` interface and
  invokes its stop-emission or timed-control method once. Task completion
  `0x61d0b0` clears the interface pointer without undoing emitter state.
  Authored task expectation is independent of the control's time.
- Particle adapter `0x613d10` clears emitter byte `+1`, preventing further
  emission without killing existing particles. A later timed control
  does not set that byte back to true.
- Decrease adapter `0x613d30` initializes the current limit to authored
  `MaxPrt` and the signed rate to `trunc(MaxPrt / time)`. Emission paths
  `0x645e50` and `0x646200` take the **old** current limit as this burst's
  cap, then store `max(trunc(old_limit - rate * dt), 0)` for later ticks.
  This still advances when the emitter is full. Existing particles are
  not culled to meet a falling cap. Both paths accept a double delta,
  but the runtime x87 mode rounds both the product and the difference
  before truncation. With cap 4 and rate 2, both originals store 3 at
  `dt = 0.5 + 2^-26`; only the CRT mode stores 2 there. Rate setup
  likewise rounds before truncating: `MaxPrt = 100` and authored
  time `0.2` produce 500 at runtime instead of 499 in CRT mode.
- A negative duration can make the cap exceed authored `MaxPrt`. With
  `MaxPrt = 4`, four live particles, and duration `-1`, both native burst
  kernels stored 5 without a birth on the first 0.25-second tick, then
  admitted a fifth particle and stored 6 on the second tick. The probe
  substituted the RNG and particle initializer, not the admission logic.
  Combat uses the growing cap for simulation; the authored-size mesh
  and native rendering above that capacity have not been compared.
- The same paths emit at most one burst per update and reset the emission
  accumulator to zero instead of catching up missed bursts. Decrease
  advances only on emission ticks and uses that update's delta, not the
  entire elapsed emission interval.
- Integer helper `0x67441c` temporarily selects x87 truncation and converts
  to a signed 64-bit integer; these callers retain its low 32 bits.
  Masked invalid conversions return a qword with zero low bits. Thus a
  zero time produces a zero stored rate, not an expectation-based fade.
- The increase branch clears decrease and writes additional fields
  `+0x10`, `+0x14`, `+0x18`, `+0x20` and `+0x24`. No consumer of this
  bookkeeping was demonstrated in the traced standard-emitter update
  paths (`0x6447c0`, `0x645330`, `0x645100`, `0x645360` and both emission
  variants). The implementation preserves the demonstrated removal of
  the decrease cap without inventing a gradual alpha/particle ramp.
  A native probe starting with four authored slots and one live
  particle stored the live count (1) as the increase baseline and the
  truncated rate (6) for a duration of 0.5, without re-enabling
  stopped emission. Standard reset (`0x644830`) clears both control
  flags and the increase rate, re-enables emission, discards live
  particles, and copies the retained gap to the accumulator. The star
  mode bypasses this reset. Both owned dumps call the star initializer
  (`0x6443e0`) from the separate model-hook HEF factory (`0x63b7fe`);
  the standard EFT reader calls the normal initializer (`0x61324b` →
  `0x644370`). Star reset is not an authored standard-EFT option.
  General increase and model-hook star behavior remain unverified.

An inventory reproducing runtime label/index object binding and recursive
bound `EffectObject` traversal across **499** owned EFT files found
**1,510** bound decrease tasks in **242** files. All target
`RtkPrtStdAtomicObject`; **1,369** have decrease/increase `(1, 0)`, and
**141** have `(0, 0)`. No bound task enables increase. Authored times span
0.2 to 5.0 seconds; disabled tasks may still contain nonzero time, which
the native reader ignores. Examples include `CA22` (decrease, 0.5),
`H_085` (decrease, 5.0), and `HW_TH03.1` (immediate stop despite stored
time 1.0).

Combat now applies these controls only at particle-task startup, sharing
the count-control arithmetic with the bounded world dust emitter.
Explicit restart clears the control. Color tasks and per-particle alpha
ramps remain independent; unsupported non-particle targets no longer
receive a synthetic fade. The old billboard regression used a target
without a demonstrated native decrease interface; ignoring that invalid
combination is not a claim about native malformed-task handling.

At this milestone, remaining gaps under `p120-eft-native-particle-simulation`
and `p122-eft-emission-control-parity` included the combat player's
48-particle/six-per-burst ceilings, emission-gap/lifetime clamps,
randomization, initial emission accumulator, emit-versus-age ordering,
hidden updates, increase bookkeeping, full reset/ownership behavior and
running-original comparisons. In particular, this change does not make
the bounded emitter a native-identical particle simulation.

Validation passes 148 combat/world-particle/task tests and 14 EFT decoder
tests, including the 499-file original corpus, plus five combat E2E tests,
the game build and targeted format/whitespace checks. Regressions cover positive
flag/default gating, preserved zero/negative time, fractional cap
truncation, the old cap and full-emitter case, startup-only dispatch,
independent task completion, preserved color, particle draining,
emission-overshoot discard and explicit restart. No parity todo is closed.

### EFT particle visibility, initial bursts and smooth-stop tails

Further inspection of the owned executable separates visibility from
emission suppression:

- Particle show `0x6135e0` and hide `0x613600` set or clear both object
  flags `+6` (update) and `+7` (render). They do not reset particle state.
- Update `0x613520` requires loaded `+4` and update `+6` before calling
  emitter update `0x6447c0`. Hidden particles therefore do not age, move,
  change their live colors, advance emission clocks or reduce count caps.
  Task setters can still change the emitter's parameters while hidden.
- Draw `0x613550` requires loaded `+4` and render `+7`, independently of
  whether live particle slots remain allocated.
- Particle main-vtable slot `+0x30` points to `0x60ed00`, which writes
  only object drain flag `+0xb`. It does not hide the object or clear
  emitter emission-enabled byte `+1`. The update branch
  `0x6447d6..0x6447f8` uses that drain flag to bypass emission, then still
  calls particle simulation `0x645100` and render-data update `0x645360`.
  Thus visible tails continue aging and rendering during smooth stop;
  already-hidden tails remain frozen and hidden until disposal.
- Emitter construction initializes both elapsed and next-interval clocks
  to zero at `0x644044..0x64404a`. Emission `0x645e58..0x645e7a` accepts
  elapsed-plus-delta greater than or equal to the next interval. The
  first visible update can therefore emit even with zero delta.
- Explicit particle reset `0x613370` calls standard non-star emitter reset
  `0x644830`, which clears live slots/count controls, enables emission
  and copies the retained next interval `+0x98` to accumulator `+0x94`.
  Reset also makes the next visible update immediately due; show itself
  does not re-prime the clock. The star-emitter guard at `+0x37` skips
  this standard reset and remains outside the verified combat profile.

The combat player now freezes hidden particle simulation and suppresses
both projected sprites and 3D quad entities without deleting their live
particles. Show resumes their saved state. Smooth-stop suppression is
passed separately to the emitter, preserving visibility and the emission
control's own flag. Dynamic-strip tail handling is unchanged.

Fresh instances and explicit restarts prime the bounded fixed-gap clock
for one immediately due burst. This reproduces the first-visible-update
condition, not the original randomized interval state: the existing
minimum gap, local RNG, particle/burst ceilings, lifetime clamps,
emit-versus-age ordering, star modes and full reset bookkeeping remained
open at this stage. Subsequent sections record the clock, force, lifetime
and emission-gap fixes. In particular, standard reset
retains its native next random gap, which is not yet modeled here.

Validation passes 149 combat/object-blend tests, five combat E2E tests,
the game build and targeted format/whitespace checks. Added regressions drive
actual hide/show tasks, verify frozen age/position/velocity/color/timers/
caps across a hidden interval longer than particle life, and check
projected and 3D entity visibility. Visible and hidden smooth-stop tails
are tested separately, including retained emission-control state.
Zero-delta restart tests verify one initial burst without repeated
zero-delta emission. An original-asset scene playback regression loads
`H_077` through the real decoder, asset loader and combat player: the
immediately shown `lz` emitter produces its authored start color on the
first zero-delta update while delayed `P_01` remains hidden.

These are native-informed fixes with original-asset regressions, not a
running-original visual comparison or full simulation parity. No parity
todo is closed.

### EFT particle emission-before-aging and clock boundaries

The owned original's emitter update `0x6447c0` calls emission dispatcher
`0x645330` at `0x6447f3`, then simulation `0x645100` at `0x6447fc`,
then render-data update `0x645360`. Emission is not deferred until after
the current particles have aged. This has observable consequences:

- New particles receive the current update's full delta before drawing,
  including movement, color/size updates and expiration.
- A newly emitted particle whose life is no greater than that delta
  expires in its birth update and never reaches drawing.
- A full emitter cannot emit into slots whose particles will expire
  later in the same update. Those slots become available to a subsequent
  emission tick, not to an additional burst in the current update.
- Emission/count-cap updates still precede simulation when the emitter
  is full; decrease does not cull the old live particles.

Both native emission variants (`0x645e58..0x645e7a` and
`0x646208..0x64622a`) add double delta to the float emission accumulator,
store the float result with non-popping `fst`, and compare the retained
sum against the next float interval. Particle age update
`0x645148..0x64516e` does the same before testing age against life.
The game's x87 control word `0x007f` rounds the addition itself to 24
significand bits, so equality triggers immediately. In both original
executables, adding `2^-26` to `0x3f7fffff` stays below a one-second
threshold, while `2^-25` triggers emission and expiration. The latter
case only defers under the CRT control word `0x027f`.

Combat and the bounded world dust emitter emit before simulation and
compare the rounded clocks. World dust also accepts zero-delta updates
so a due initial burst or stored boundary state
can be processed without advancing time; negative/nonfinite deltas remain
rejected. Combat removes expired particles before their movement/color
updates. Existing color/drain expectations now include birth-frame age;
spawn-geometry tests use zero-delta initialization to isolate geometry
from the newly correct birth-frame simulation.

Validation passes 167 combat, object-blend, world-particle and dust-task
tests, including owned original effect/model playback, plus five combat
E2E tests, the game build and targeted format/whitespace checks. Four new tests
cover combat/world full-cap retirement, delayed refill, birth-frame aging
and immediate expiration, plus emission/age sums just below a threshold
whose runtime addition rounds up to equality. Existing color, visibility, reset and
smooth-stop tests pass with their phase-dependent expectations updated.

This fixes phase order and the demonstrated comparison boundaries,
not the complete original particle simulation. Native process-global RNG,
gap/burst/lifetime/color randomization, sparse-slot reuse and draw order,
combat particle/burst ceilings, force/transform adapters, star modes,
full reset bookkeeping and running-original comparison remain open.
The host still supplies float delta; this is not a claim of arbitrary
x87 extended-precision or original engine-clock bit identity.
No parity todo is closed.

### EFT scalar particle gravity and displacement order

The owned particle reader `0x612317..0x61239f` reads
`Attr_Prt_Force_x` and stores it in emitter scalar `+0xf0`. It also
looks up `Force_y` and `Force_z`, but discards their parsed float values
with `fstp st(0)`; neither becomes an acceleration component.

Native emulation of the force and attraction readers
(`0x0061222f..0x006123a5`) with property lookup substituted confirmed
zero defaults, integer-to-float conversion, and lowercase axis suffixes.
The decoder retains authored `Force_y/z` for inspection but playback
still ignores them.

Standard simulation `0x645171..0x6451eb` computes displacement from the
particle's old velocity, applies the mode-dependent displacement transform
and adds it to position. Only afterward, `0x6451ee..0x6451fd` subtracts
`emitter[+0xf0] * delta` from velocity Y. Positive authored X therefore
means downward Y gravity, while negative X accelerates upward. It does
not accelerate velocity X. The product and subtraction stay in the x87
registers until the final velocity write, but the active `0x007f` control
word rounds the product before subtraction. Both dumps publish
`0x32000000` from velocity and force `0.1` with delta `0x3f7fffff`;
the CRT control word instead publishes `0x31cccccd`.

An audit reproducing runtime object binding and recursive bound sub-effects
across the 499 owned EFT files found **3,216 bound particle occurrences**.
Of those, **1,954** have nonzero `Force_x`, **548** have nonzero `Force_y`,
and none have nonzero Z. Authored X spans -1000 to 800; Y reaches 25.
For example `419` / `lz.1` uses `(-10, 0, 0)`, and `B14` / `lz2` uses
`(-5, 5, 0)`. Treating the triple as acceleration visibly changes both
gravity direction and trajectories, including effects whose only nonzero
authored channel is the ignored Y.

Combat now displaces with the old velocity and then applies scalar
downward-Y gravity, ignoring the other two channels. The typed decoder
retains the authored triple for inspection and compatibility, with its
native meaning documented. Combat and bounded world particles both round
the gravity product before subtracting it from the old velocity.

Validation passes 170 combat, object-blend, world-particle and dust-task
tests, including owned original effects/models. Focused cases cover
positive, negative and zero gravity, ignored nonzero Y/Z, two consecutive
displacement-before-gravity updates, and cancellation near a float
boundary that distinguishes runtime rounding from the CRT mode.
The world cylinder regression also checks that initial gravity
changes velocity but not the same update's displacement.

This does not complete force/transform parity: the combat emitter's
initial direction/position distributions, rotated/scaled particle-frame
adapters, attraction, star modes and full RNG ownership remain open.

The same native inspection identified a separate sparse-slot issue,
tracked in `p123-eft-native-particle-slot-reuse`. Emission loops
`0x645f50..0x645f96` and `0x646300..0x646346` scan allocated slots in
order, initialize the first inactive slot, increment the emitted count,
and only then compare it to the requested burst. A sampled zero or
negative burst can therefore reuse one inactive slot, whereas it appends
none if no inactive slot exists. `H_077` / `P_01` has authored burst
20 with bias 20, so zero is a reachable sample, not merely malformed
input. Current compact particle vectors and burst handling do not
reproduce native allocation/reuse or draw order. This remains an
investigation, not an implemented fix.

No running-original visual comparison was performed, and no parity todo
is closed.

### EFT authored particle lifetimes without synthetic clamps

The owned particle reader `0x611ec7..0x611f32` defaults both
`Attr_Prt_PrtLife` and `Attr_Prt_PrtLife_Bias` to zero, then stores the
numeric values as floats in emitter `+0x114` and `+0x118`. Native
emulation with only property lookup substituted confirmed that integer
and float inputs preserve their sign. The reader does not impose a
minimum positive lifetime.

Common particle initialization `0x6467ac..0x6467ea` calls process-global
CRT `rand` unconditionally, including when bias is zero. Its x87 expression
is `rand * (bias - (-bias)) * C + base + (-bias)`, where `C` at
`0x843950` is float `1/32767`. The result is stored directly in particle
`+8`, with no floor or ceiling. Zero bias therefore preserves the authored
base lifetime. Both standard emission modes call this initializer
(`0x645f6c`, `0x6463e1`).

Simulation `0x645148..0x645168` advances age and retires a particle when
age is greater than or equal to its sampled lifetime, before movement or
color updates. Zero or negative lifetime consequently expires in the
birth update, even at delta zero; it is not extended to a visible
minimum.

The 499-file bound-object audit found 3,216 particle occurrences:

- 116 have base lifetime above the combat runtime's former 3-second cap.
- Two have base lifetime below its former 0.15-second floor, both
  `H_165` nested emitters with authored base 0.1 seconds.
- Base lifetimes range from 0.1 to 100 seconds; none hit the decoder's
  former 0.05-second floor.
- 2,068 have nonzero lifetime bias. Only two of the above-3-second
  occurrences are unbiased: `H_XS003/rq` / `lz2` at 5 seconds and
  `H_B07_X03` / `lz5` at 4 seconds.

The decoder now keeps finite authored lifetimes unchanged and uses the
native zero default. Combat no longer clamps the base lifetime to
`[0.15, 3]`. Bounded world particles no longer floor the sampled lifetime
at `1e-4`; their existing strict admission profile is unchanged. Particle
count/burst limits were not raised as part of this change.

Validation passes 172 shared combat/object-blend/world-particle/dust-task
tests, 15 decoder/corpus tests covering all 499 owned EFTs, five combat
end-to-end tests, the game build, and targeted format/whitespace checks.
Regressions exercise missing/negative/zero/short/long lifetime decoding,
birth-update retirement of nonpositive lifetimes, and exact expiration
across two half-lifetime updates. The world case uses a positive unbiased
lifetime below its removed floor.

This removes an approximation, not the remaining lifetime/RNG gap.
At this milestone, combat did not sample authored lifetime bias; bounded
world particles used local RNG ownership, different draw order and
approximate sampling arithmetic. Full emitter transforms, sparse slots,
reset/ownership retirement and original-game visual acceptance also
remain open under `p115`, `p116`, `p120` and `p123`.

No parity todo is closed.

### EFT zero-gap emission cadence without synthetic floors

The owned reader `0x611d61..0x611de2` defaults `Attr_Prt_EmitGap` and
`Attr_Prt_EmitGap_Bias` to zero and stores both unchanged in emitter
`+0x10c` / `+0x110`. Neither reader nor standard emission imposes a
positive interval floor.

Native emulation of the count and interval reader (`0x00611ccf..0x00611de8`)
with only property lookup substituted confirmed that integer intervals
and biases convert to float, and float capacity, burst and burst bias
truncate toward zero, preserving the sign. Defaults remain 100 for
capacity and zero for burst, interval and their biases.

Both standard emission paths (`0x645e58..0x645ed0`,
`0x646208..0x646280`) compare the accumulated elapsed time against the
retained next interval. When due, they reset elapsed to zero, draw one
new random interval, then process decrease/capacity and burst selection.
There is no catch-up loop or retained overshoot. For zero gap and bias,
the next interval remains zero, so every visible update is due,
including repeated zero-delta updates while capacity is available.

The next-interval CRT draw at `0x645e9e` / `0x64624e` is unconditional
even with zero bias and even if the emitter is full. It precedes the
capacity test and the conditional burst-bias draw. This is additional
evidence for the outstanding process-global RNG ordering work, not an
implemented random-stream fix.

The 499-file bound-object audit found 2,865 zero-base-gap occurrences
among 3,216 bound particles; 2,861 also have zero gap bias. These are all
the occurrences below either the decoder's former 0.01-second floor or
combat's former 0.03-second floor. No authored base gap is negative;
41 occurrences have nonzero gap bias, including four with zero base.

The decoder now uses the native zero default and preserves finite
authored intervals, including nonpositive values. Combat removes the
0.03-second floor from interval comparisons and from its immediate-due
creation/restart clock representation. It still emits at most one burst
per update, discards overshoot, and retains the existing count/burst
ceilings. Bounded world particles already permit zero gaps and are
unchanged.

Validation passes 175 shared combat/object-blend/world-particle/dust-task
tests, 16 decoder/corpus tests covering all 499 owned EFTs, five combat
end-to-end tests, the game build and targeted format/whitespace checks.
Regressions cover repeated zero-delta updates for zero/negative gaps,
a 1/128-second threshold, discarded overshoot, and immediate restart.
Original `H_136` / `lz3.2` demonstrates repeated zero-gap emission through
normal scene playback. Original `H_077` / `lz` has gap 2 seconds: it
emits immediately when first shown but not again on the next zero-delta
update, preserving the distinction between priming and a zero interval.

Combat still does not decode/sample gap bias, and reset does not retain
the native randomized next interval. Random ownership, sparse-slot
reuse, count/density limits and running-original visual acceptance remain
open. This is not a full native cadence or combat parity claim, and no
parity todo is closed.

### EFT independent particle dimensions and constant-size mode

The owned reader `0x611e14..0x611e8b` loads **`Attr_PrtSize_x/y`**
(global name slots `0x8bf6c8/cc`) into emitter `+0xe4/e8`, with defaults
4 and 4. These are the constant-size properties, not the similarly
named `Attr_Prt_PrtSize_x/y`. The `SizeGradual` reader
`0x6128a0..0x612ae4` defaults its flag to 1 and enables it only for a
positive integer. Separate `StartSize_x/y` and `EndSize_x/y` values
default to zero; they do not inherit the constant size.

Native emulation substituting property lookup confirmed the constant
dimensions, ramp endpoints and biases accept signed integers and floats
on their exact lowercase axis keys. `SizeGradual` truncates float inputs
before testing positivity (`0.75` is off, `1.75` is on). Ramp channels
are read even when gradual sizing is off. The combat decoder matches
these reads without changing size sampling or rendering.

When gradual sizing is enabled, initialization `0x647008..0x64716d`
samples four endpoint components and stores per-axis start values and
float rates `(end - start) / particle_life`. The CRT draws at
`0x647054`, `0x647093`, `0x6470d2`, `0x647111` occur even for zero biases.
Constant-size mode skips these draws and ramp allocation.

Simulation `0x6452dc..0x64531e` either evaluates
`start + stored_rate * stored_age` for each axis or copies the constant
dimensions. Render-data writes `0x645add..0x645ae9` copy particle
`+0x14` and `+0x18` independently into the size stream. Neither path
collapses them to a square or clamps the values to combat's former
4..48 / 2..64 ranges.

The 499-file bound-object audit found:

- 3,132 gradual and 84 constant-size particle occurrences.
- 1,413 with nonsquare dimensions in the selected constant/ramp mode.
- 378 gradual occurrences with a start/end component above 64.
- Seven gradual occurrences with a zero end component.
- 55 gradual occurrences with nonzero size biases.

Examples include constant `(5, 60)` emitters in `H_TH04.1/rq`,
constant `(1.2, 10)` in `HW_TL02.1/rq`, and gradual `(10, 60)` /
`(5, 60)` emitters in `CA43/rq`. The former maximum-component sizing
turned these narrow streaks into squares. `H_B12_X02/rq` includes
authored shrink-to-zero endpoints, which the positive end-size floor
also changed.

The typed decoder now retains the constant dimensions and positive-only
gradual flag with their native defaults. Combat carries independent
width/height starts and stored rates; constant mode ignores ramp
endpoints, and gradual mode no longer clamps the dimensions. The 3D
quad writer consumes each axis separately. Projected sprite size is now
`[width, height]`, and the UI fallback propagates both axes through its
halo/core rectangles. Legacy afterimages and billboard fallback sizing
remain square.

Validation passes 176 shared combat/object-blend/world-particle/dust-task
tests, 17 decoder/corpus tests covering all 499 owned EFTs, five combat
end-to-end tests, the game build and targeted format/whitespace checks.
A render-object-backed regression checks actual vertex-buffer extents
alongside projected sizes at birth and later ages for constant `(2,100)`,
growing rectangles, shrink-to-zero endpoints, and signed/degenerate
dimensions. Decoder cases cover missing/default and negative/zero/
positive flag values without cross-filling independent size channels.

At this sizing milestone, size-bias samples and their shared random-stream
ownership remained unimplemented in combat. Atomic/frame scaling,
billboard axis/rotation adapters, initial particle distributions and original-game visual
comparison remain open. The projected fallback still has its existing
pixel-size clamps and approximate glow rather than original textured
rendering. Wider arithmetic here does not claim x87 bit identity.
No parity todo is closed.

### Particle velocity biases and lookup normalization

The owned binary's velocity reader at `0x611f38..0x6120f8` defaults
speed, direction and every bias channel to zero. The speed-bias property
is spelled `Attr_Prt_initVel_Bias` (lowercase initial `i`); direction
biases are `Attr_Prt_InitDir_Bias_x/y/z`. Spawn code
`0x6467ed..0x646934` samples signed speed, then each direction component,
normalizes the direction through `0x694260`, and multiplies by speed.
The preceding lifetime draw and these four velocity draws occur even
when their biases are zero. Negative sampled speed reverses direction;
zero direction stays zero rather than acquiring an upward fallback.

Emulation substituting property lookup confirmed the native float accessor
accepts both integers and floats for all eight fields. It preserves signs,
and wrong-case keys such as `Attr_Prt_InitVel_Bias` and `Attr_Prt_InitDir_Z`
are not requested. The typed decoder now follows these reads without
changing spawn normalization or RNG consumption.

The normalizer is not exact Euclidean normalization. It stores squared
length as an f32, adds `0x800` to its bits, selects a 12-bit index
`(rounded >> 12) & 0xfff`, and reconstructs inverse length by adding
`(!rounded >> 1) & 0x3fc00000` to the selected inverse-square-root table
entry. Original table generation at `0x694884..0x69490c` computes
reciprocals of square roots with x87 before storing f32 entries.
The implementation synthesizes the selected entry instead of embedding
a copied binary table. Zero squared length bypasses the table.

A session-local Unicorn probe executed the owned binary's original table
generator and normalization helper. All 4,096 reconstructed table
entries and 10,000 deterministic sampled-vector outputs matched their
native f32 bits. Native error-reporting callbacks were stubbed in emulator
memory only; no owned binary was modified. The Rust helper reproduces
the vector result, not those RenderWare logging hooks. Particle birth
uses the game-time 24-bit squared-length arithmetic rather than the
wider comparison profile of that probe. Both original builds select
the neighboring table entry for direction bits
`[0x400a0cc1, 0x411f2f99, 0xc0d0a8e9]`, yielding velocity bits
`[0xbf090358, 0xc01dfd8d, 0x3fcf17c0]` at speed `-3`. The real CRT
state after the five lifetime/velocity draws is `0xcae1df84` in
both precision modes from seed 1.

The 499-file bound-object audit found 1,368 particle occurrences with
direction bias, 1,664 with speed bias, 896 nonzero nonunit base
directions, and 124 zero unbiased directions with nonzero base or biased
speed. For example, `H_136/lz3.2` has zero base direction with `(2,0,2)`
bias and speed 100; `HW_XS013/lz5.1` uses direction `(0,0.1,0)`,
direction bias `(0.1,0,0.1)` and speed `4 +/- 2`.

Combat now uses authored velocity biases instead of fixed `0.35`
direction jitter. Both combat and bounded world particles use the
lookup normalizer, and the world path no longer invents upward motion
for a zero direction. Validation passes 180 shared tests, 18
decoder/corpus tests, five combat end-to-end tests, the game build and
targeted format/whitespace checks. Regressions include native-emulated
normalization bit patterns, signed speed, zero directions, bias-axis
constraints and varying sampled magnitudes.

Process-global CRT RNG ownership, native sampling arithmetic and draw
interleaving remain unresolved. At this velocity milestone, combat still
omitted the lifetime draw, used its local RNG, reused direction samples
for synthetic position jitter, and applied an approximate yaw-only
transform. World draw order also remained approximate. These changes
did not establish original-game visual acceptance or close any parity
todo.

### Particle spawn volumes and position sampling

The original reader at `0x612e19..0x612f40` decodes the GBK emitter
names `长方体`, `圆柱体`, and `圆球体` as cuboid, cylinder, and sphere.
Missing or unrecognized names select cuboid. `Attr_Prt_Size_x/y/z`
default independently to zero and are not the particle-quad dimensions.
The typed decoder now retains both emitter shape and these signed
dimensions; it GBK-decodes the shape rather than using the generic
lossy UTF-8 property accessor.

Targeted emulation of the particle frame and volume readers
(`0x612c12..0x612e19`, `0x612e9b..0x612f40`) confirmed all twelve
components use exact lowercase axis keys and accept signed integers
and floats. Position, rotation and volume default to zero, and scale
defaults to one per axis. The probe substituted property lookup and
skipped frame rebuilds to inspect the raw reader fields. The decoder
matches those reads without changing transform composition or sampling.

Original normal-emitter initialization has three distinct distributions:

- Cuboid (`0x646a63..0x646b3d`) samples `Size_x` onto X, `Size_y`
  onto Z, and `Size_z` onto Y, in that draw order. Each span uses its
  stored f32 negative/positive half-size bounds, a raw CRT draw, and the
  f32 reciprocal-of-32767 constant without an intermediate f32 unit
  sample.
- Cylinder (`0x646b42..0x646c2b`) first stores an f32 angle using
  multiplier bits `0x3949116c`. It independently samples the X and Z
  radii between `Size_x/2` and `Size_y/2`, multiplies by sine/cosine
  of the shared angle, then samples Y across `+/- Size_z/2`. It is
  not a uniform-area annulus and must not reuse one sampled radius.
- Sphere (`0x646c32..0x646cdc`) rejection-samples XYZ inside the unit
  ball, consuming three draws on every attempt. Under the runtime x87
  mode all three components and their squared sum are rounded, even
  though Z remains in a register. All axes use `Size_x/2`; `Size_y/z`
  do not affect this mode.

A session-local Unicorn probe executes the original sampler blocks,
substituting only predetermined return values for CRT `rand()`.
Across 1,000 cases per shape, all 3,000 reconstructed positions and
consumed draw counts matched native output bits. Inputs include signed
and reversed dimensions; a dedicated sphere case rejects a corner
before accepting its next three samples. This is sampled evidence,
not an all-input x87 or cross-platform transcendental identity claim.
Runtime probes in both original builds distinguish the staged spans
on cuboid and cylinder samples. For sphere, draws `[31832, 13494, 21011]`
round to squared length exactly one and are accepted at runtime. The
wider CRT mode rejects them and uses a second triplet, consuming three
extra draws. The cylinder retains the more precise sine/cosine result
until multiplying it by the already rounded radius.

Combat now samples authored volumes separately from velocity instead
of correlating position with direction samples through a fixed
six-unit positive-Y jitter. Sampled offsets follow the current emitter
anchor and heading. The bounded world path shares the sampler, fixing
its former cuboid Y-before-Z draw order and cylinder arithmetic; its
strict admission still supports only its previous cuboid/cylinder set.

Validation passes 183 shared combat/object-blend/world-particle/dust
tests, 19 decoder/corpus tests covering the 499 owned EFT files, five
combat end-to-end tests, the game build, and targeted format/whitespace
checks. Regressions retain six native-emulated position/draw-count
goldens, GBK shape/default/signed-size decoding, zero-volume spawning
at the emitter, and heading-rotated cuboid emission.

At this spawn-volume milestone, combat still used its local LCG rather
than process-global CRT state, and world spawn attributes used a different
overall order from native. Complete emitter/parent frame transforms,
star-vertex sampling, sparse slots, authored density, and original-game
visual comparisons remain open. No parity todo is closed.

### Particle birth lifetime and independent size-bias sampling

The original lifetime initializer `0x6467ac..0x6467ea` always draws once,
even for zero bias, then stores
`draw * (bias - -bias) * f32(1/32767) + base - bias` as f32.
The running game's x87 mode rounds each operation before the next.
Both original builds publish `0xbdcb4332` for base `0.2`, bias `0.3`
and the first real CRT draw from seed 1; the wider CRT arithmetic
publishes `0xbdcb4331` with the same post-draw RNG state.
Speed and XYZ direction initialization use the same arithmetic and follow
that draw. Combat now samples lifetime before those velocity attributes
instead of fixing every particle to the base lifetime. Nonpositive
samples still expire during their birth update without a positive floor;
size rates and subsequent age calculations use the stored sampled life.
The bounded world lifetime path also uses this scalar arithmetic.

The size reader `0x61292f..0x612ae4` independently defaults all four
`Attr_Prt_StartSizeBias_x/y` and `Attr_Prt_EndSizeBias_x/y` channels to
zero and preserves their signs. With gradual sizing enabled, spawn code
`0x647008..0x64716f` consumes four draws in start-X, start-Y, end-X,
end-Y order, even when every bias is zero. Size sampling adds negative
bias before base, unlike the lifetime initializer's final additions.
Constant-size mode skips these four draws and ignores ramp biases.

The particle spin readers (`0x611e91..0x611ec7`, `0x612ae4..0x612c12`)
default the constant, ramp and bias values to zero and accept signed
integers and floats. Emulation substituting property lookup confirmed the
gradual flag tests the converted integer (`0.75` is off, `1.75` is on).
The ramp and bias values are read and stored even when gradual spin is off.
The combat decoder now matches these reads without changing playback.

Start-X, start-Y and end-X are stored as f32 samples, while end-Y
stays in x87 until its gradient write. The runtime control word
still rounds every operation to 24 significand bits, including the
reciprocal of stored lifetime and the endpoint difference. Both
original builds publish Y rate `0x3f662069` for the asymmetric
biased-size fixture, versus `0x3f66206e` under the CRT control word.
Combat carries sampled starts and stored per-axis rates into its
existing rectangular-quad writer.

A session-local Unicorn probe executes the original lifetime and size
blocks with predetermined CRT return values. All 10,000 scalar cases
and 10,000 independent size/rate cases matched native output bits;
the probe also verifies unconditional lifetime draws, four gradual-size
draws, and no constant-mode size draws. This remains sampled evidence,
not an all-input x87 precision guarantee.

Validation passes 186 shared combat/object-blend/world-particle/dust
tests, 20 decoder/corpus tests covering all 499 owned EFT files, five
combat end-to-end tests, `shared --all-targets` checking, the game build,
and scoped format/whitespace checks. New regressions cover native bit
patterns, signed/missing bias channels, sampled nonpositive-life
retirement, positive lifetimes below 0.15 seconds, varied start/end
dimensions with sampled-life gradients, and constant-mode bias bypass.

At this birth-sampling milestone, combat projected local LCG outputs
to 15-bit draws without native process-global CRT ownership. Color/
2D-rotation blocks, random emission gaps/bursts and cross-object
interleaving were incomplete. Bounded world particles admitted only
zero size bias and omitted those size draws. Full frames, slots,
density and original-game visual acceptance remained open.

### Shared EFT CRT draws, retained intervals, color ramps and particle angles

Native `rand` at `0x6751e8` reads/writes global state `0x8c4190`,
advances it by `state * 214013 + 2531011` modulo 2^32, and returns
`(state >> 16) & 32767`. EFT task timing, all active/nested combat
emitters, sampled gaps and particle birth attributes now share one
player-owned instance of that generator instead of independent task
and per-emitter streams. This is not yet a process-global game stream.

An important newly verified seeding contract prevents closing RNG
parity: emitter construction at `0x644205..0x644210` calls
`time(NULL)` and `srand` (`0x6751de`), resetting every native CRT
consumer. Other seed call sites are `0x5905c3`, `0x6675fd` and
`0x66764d`. At this milestone gameplay still used `CombatRng`'s
xorshift64* state, and scripting/world consumers were not unified. Clock injection,
construction-time reseeding and cross-system draw order remain open.

Combat emission now retains its sampled next interval, including across
standard restart. Due updates discard overshoot and always draw the
next interval before checking the particle cap, even for zero bias or
a full emitter (`0x645e58..0x645ed0`). A regression seeds a retained
interval explicitly when checking rounded clock thresholds; a
fresh emitter instead begins with native next-interval zero.

Color initialization `0x646d48..0x646fe3` consumes eight unconditional
draws when gradual color is enabled and Total is off: start RGBA then
end RGBA. Reader `0x6126af..0x612885` masks authored color and bias
channels to low bytes, then multiplies by the f32 reciprocal of 255.
The initializer stores every sample except final end-alpha before
deriving per-channel rates from sampled life. Runtime precision still
rounds that endpoint before computing the rate. Both original builds
publish blue/alpha rates `0xbe946747`/`0xbf5cebf6` for the biased-color
fixture, with all eight draws retained. Update
`0x645292..0x6452d9` evaluates start plus stored rate times stored age;
blue/alpha products also spill to f32 before the addition. Combat
now preserves these paths instead of interpolating fixed endpoints.
Total/disabled ramp modes skip these random draws.
The bounded field emitters share the same color and size ramp arithmetic
with combat. Native size, red and green retain the product in registers,
but the active x87 control word `0x007f` rounds every product before the
addition regardless of register storage. Both dumps publish zero for
all four colors, both sizes and the angle from start `1`, rate
`-1 - 2^-23` and age or delta `1 - 2^-23`. The CRT control word instead
retains a `2^-46` residual in the unspilled channels. This does not
change initialization or RNG consumption.

Angle initialization `0x64716f..0x647210` draws start/end only when
`2DRotateGradual > 0`. The end is retained in a register, but runtime
arithmetic rounds it before subtracting the start. In both original
builds, start `0.3` with bias `0.4` and draw `12345` samples to
`0x3e4e3c06`, not the wider CRT mode's `0x3e4e3c04`.
The rate is end minus start, **not divided by lifetime**. Update
`0x645246..0x64525d` adds rate times delta to the current angle.
Constant mode retains the authored angle without treating it as
angular velocity. Combat now rotates actual particle quad axes;
bounded world particles also retain constant angles correctly.
Object-specific RotateTask adapters and projected UI fallback
orientation are separate remaining gaps.

Unicorn execution matches 10,000 native color/rate cases and 10,000
angle/rate cases, with exact draw counts. A shared-stream regression
matches native CRT state `0x2d128b23` after two gap-plus-16-draw births
from seed 1 and `0x074d495a` after the following task-duration draw.
Render-object-backed tests inspect quarter-turned rectangle vertices.
Validation passes 191 shared tests, 21 decoder/corpus tests covering
499 EFT files, five combat E2E tests, all-targets checking, game build
and scoped formatting/whitespace checks. No parity todo is closed.

### Sparse particle slots and authored emission density

The native maximum-count reader defaults to 100 at
`0x611cce..0x611d0c`; burst and burst bias default to zero at
`0x611d12..0x611d5e`. Combat decoding now preserves signed authored
counts/biases instead of forcing a positive burst or clamping maximum
count to 128. Simulation and mesh allocation no longer replace these
with synthetic 48-particle/six-per-burst limits.

Both native update paths (`0x645f50..0x645f94` and
`0x646300..0x646344`) scan allocated slot pointers ascending.
An inactive slot is initialized **before** checking the emitted count:
a zero/negative request revives one reusable slot but allocates none
when no inactive slot exists. Positive remaining requests append slots.
Runtime particles now retain logical slots while dense render views
remain in ascending slot order; stable expiration no longer moves a
world emitter's last particle into an earlier slot.

Reset `0x644830..0x644897` marks particles inactive, clears live count,
retains the pointer array/allocation count, and copies the retained
gap into the clock. Both combat and bounded-world reset retain this
history, allowing native nonpositive-burst reuse after restart.
Released combat roots also restore this history when reacquired by combat:
the shipped `H_077` emitter `lz` resumes immediately due at its retained
gap, with no live particles, and a zero-count burst revives a retained
slot only on a cache hit. The supported `H_077` and `H_187` field hosts
store the same history in ObjectList order, including on group teardown.
The `H_077` round trip from field to combat and back retains its gap
and inactive slots without retaining live particles or reusing stale
state from the receiving scene's idle draws. A separate `H_187`
teardown fixture seeds distinct histories into its three emitters and
verifies that each returns to the matching field slot after combat.
Burst sampling `0x645f07..0x645f45` uses a signed inclusive range,
accepts either bias sign, and skips its random draw when endpoints
match. Full emitters skip burst/birth draws but still sample next gap;
bounded-world emission now preserves that gap draw too.

Unicorn execution matches 1,536 sparse-reuse cases across both paths,
10,000 signed-burst/draw-count cases, and reset's retained allocations/
clock. Focused regressions cover 600 simultaneous combat particles,
ascending hole reuse, nonpositive requests before/after reset, signed
density decoding and full-cap draw gates. Validation passes 194 shared
tests, 22 decoder/corpus tests, five combat E2E tests, all-targets
checking and the game build. This closes the identified synthetic
density caps and compact-slot behavior, not full particle parity:
frame transforms, process-global seeding/consumption, bounded-world
attribute draw order and running-original visual acceptance remain.

### Full emitter frames and current-frame local particle motion

Original setup `0x6466c0..0x64678a` replaces scale, post-combines
X/Y/Z rotations, then translation: row-vector `S * Rx * Ry * Rz * T`,
or column-vector `T * Rz * Ry * Rx * S`. Native emitter offsets
`+0x64` and `+0x70` hold scale and translation, respectively.
The ordinary birth branch `0x646cdf..0x646d2e` transforms the sampled
local position by its frame, and update `0x645171..0x6451fd` transforms
each local velocity-times-delta displacement by the **current** frame,
then applies gravity to local Y velocity after moving.

Combat now shares the bounded-world emitter matrix builder, preserves
signed/nonuniform scales and all Euler axes, and passes full matrices
through nested emitter updates rather than decomposing them into yaw
and componentwise inherited scale. Spawn positions use the full frame;
velocity remains local for subsequent updates. Moving the emitter
does not rebase already-born particle positions, but changing its
rotation or scale changes their next displacement. The existing
gravity regression now includes its fixture's authored 1.5 scale,
which the previous world-axis integration incorrectly ignored.

Unicorn executes the original frame builder, point helper and particle
update with the native scalar matrix backend and generated normalization
tables; only frame dirty propagation/LTM lookup are supplied by the
probe. For position `(10,20,30)`, rotations `(30,45,60)` and scale
`(2,-3,4)`, local birth `(1,2,3)` becomes approximately
`(23.016834259,20.153512955,33.812934875)`. Local velocity `(1,2,3)`
over 0.25 seconds moves an existing `(10,20,30)` particle to
`(13.254208565,20.038377762,30.953233719)`; gravity 4 leaves local
velocity `(1,1,3)`. Replacing the frame with translation `(100,200,300)`,
Z rotation 90 and scale `(1,2,-3)` produces the next position
`(12.754208565,20.288377762,28.703233719)`, without adding that new
translation. Runtime and nested-emitter regressions match these native
goldens within `1e-5`; this is not a bit-exact floating-point claim.

Validation passes 197 shared tests, five combat E2E tests, all-targets
checking, game build and scoped style checks; the unchanged decoder
milestone's 22 corpus tests also passed. Special particle frame branches,
non-particle rotation adapters, full inherited-task contracts, global
random ownership/seeding and running-original frame comparisons remain
open. No full-parity todo is closed.

`Attr_prt_Inherit_Frame` selects a different particle coordinate space.

The native particle reader (`0x00613123..0x0061318c`) converts both
`Attr_Prt_AlphaBlend_off` and `Attr_prt_Inherit_Frame` to integers before
testing positivity. Emulation substituted only property lookup: omitted,
`-2` and `0.75` selected additive blend and left frame inheritance off;
`1` and `1.75` selected standard alpha blend and enabled inheritance.
The combat decoder follows these rules. The bounded field adapter still
admits only its supported authored flag values.
The original reader defaults it to zero and sets emitter byte `+4` only
for a positive value (`0x613153..0x613189`). Ordinary emitters with that
byte set keep the sampled birth position and subsequent displacement
local (`0x646cdf..0x646d2e`, `0x645171..0x6451fd`). Publication then
transforms the stored center through the *current* emitter frame
(`0x64592f..0x64597a`). With the byte clear, birth and displacement
are transformed as above, and publication uses the stored world
position without another transform.

The 499 shipped EFTs have 1,665 task-bound particle objects with this
flag enabled and 1,546 with it disabled, including nested effects.
`H_137` uses both modes in the same effect.

Native branch probes used the same signed-scale, Z-rotated frame at
birth and update, but moved its translation from `(10,20,30)` to
`(100,200,300)`. The probes substituted the frame lookup and point/vector
helpers. A particle born at local `(1,2,3)` with local velocity `(1,2,3)`
renders at `(95,201.25,288.75)` after a quarter-second in inherited mode
and at `(5,21.25,18.75)` otherwise. Combat applies this distinction to
both quad and overlay centers without changing draw counts or local
gravity. Point-strip and explicit spawn-list branches, and live visual
comparison, remain open.

Combat also applies the separately authored radial `Gravitate` field
and its `Gravitate_Pos` target (`0x61222f..0x612314`). After integrating
ordinary motion and scalar downward-Y gravity, the original
`0x645200..0x645245` calls `0x647220` at either signed threshold
`abs(strength) >= 0.0001`. For ordinary emitters the target is taken
in the same space as the stored particle: emitter-local in inherited
mode, or transformed by the current world matrix otherwise.
`Gravitate` moves the center directly by
`normalize(target - position) * strength * dt`; it does not modify the
velocity or consume random draws.

Of the 499 shipped EFTs, 335 contain task-bound particles at or above
the threshold: 893 world-space and 542 inherited-frame objects.
`H_137` uses both modes; all five task-bound emitters in `CA43` use
world-space radial motion.

Native execution with synthesized normalization tables and substituted
frame lookup/transform helpers verified attraction, repulsion and both
threshold boundaries. With a `(100,200,300)` frame rotated 90 degrees
around Z and scaled `(1,2,-3)`, authored target `(4,3,-2)`, local
velocity `(1,2,3)` and a 0.25-second tick at strength 12, the world-space
case moves `(96,201,291)` to approximately `(94.828537,201.721527,291.707733)`.
The corresponding inherited case moves local `(1,2,3)` to
`(2.540402,2.734619,1.051887)`. The combat regression also checks that
the velocity still changes only through scalar gravity.

Ordinary world-space births (`0x646d26`), radial targets (`0x6472e7`)
and inherited draw centers (`0x645972`) dispatch through the RenderWare
point transform. Running these sites with both Windows SSE backends in
both builds gives `(2,1,1)` for point `(16777216,1,1)` with first matrix
row `(1,1,1,-16777216)` and unchanged Y/Z rows. The scalar summation
gives `(0,1,1)`. Field and combat now share the Windows point order for
these particle paths; vector displacement is unchanged.

Bounded field emitters share combat's radial update: lookup-table
normalization (`0x694260`), followed by displacement and position
addition (`0x647324..0x647363`). At runtime, the squared length,
strength-times-delta and all displacement products round before
their consumers. In both original builds an axis-aligned cancellation
publishes zero instead of the CRT mode's `0xa8800000`; a non-axis
fixture also selects a different reciprocal-table entry. The repulsion
fixture retains its exact bits in both modes. These probes reconstruct
the normalization tables and supply the target in particle coordinates.

### Model-hook HEF emitters and weapon strip admission

The explicit spawn-list branch (`0x646951..0x646a5e`) belongs to the
model-hook `.hef` loader, not the standard `.eft` reader. Group
registration `0x6306a0` reaches `0x6305e0`, which first tries a model-hook
emitter (`0x63a330`, `0x63a410`, `0x6443e0`) and then a strip (`0x63ba40`,
strip reader `0x63bb68`). The former looks for `hook_effect` on the model
and accepts `Hook_Tag` zero, including an absent tag; the latter accepts
exactly one. Running both native tag branches with property access
substituted confirmed missing, negative, zero, one, and two.

The local `Equip` table has 27 populated `EA_EF1` rows referencing
25 distinct `DG` strips; `EA_EF2` and `EA_EF3` are empty. All 25
loose `DG` scripts have `Hook_Tag=1`; 75 `ZL`-family scripts contain
particle fields without a tag and are not equipment strip references.
All 100 are `[1,1]` node sections with an empty root name and zero
children. The weapon-trail loader now uses the bounded effect-node
reader for that complete section and retains its positive-life and
tag-one admission checks, so the shared encoding does not admit
model-hook particles as ribbons.
The model-hook factory is the only direct caller of `0x6443e0` in
both builds. That constructor sets the star guard and parents the
emitter to the model's `hook_effect` frame. Star birth selects a
position from the emitter's vertex array and draws three independent
position biases (`0x646951..0x646a5e`), instead of sampling a standard
EFT volume. Of the 75 particle HEFs, 66 request point rendering and
nine use the non-point path; none enable strip or ordinary inheritance.
Among the 499 shipped EFTs, 251 particle nodes enable point rendering
but none also enable `Attr_Prt_Strip`; the point-strip matrix branches
are not part of the observed standard EFT corpus. Live point-strip
rendering and stock use of the `.hef` particle path remain open.

Both original executables register a field-object adapter,
`giEffectPlayWithOBJ` (`0x005d4d80`). It resolves the object, stops any
valid EFT handle at object `+0x1cc`, then stops any valid HEF handle at
`+0x1d4`. It attempts model-hook HEF registration with the object's
model (`+0x14`) first. Only if the returned HEF handle is invalid does it
register an immediate EFT (`0x0062fcf0`) with the authored name, object
translation (`+0xac`), and the caller's repeat argument. The fallback
receives a position rather than a live model binding.

`giEffectStopWithOBJ` (`0x005d4e70`) checks the same two handles in the
same order. The EFT goes through smooth stop (`0x00639b60`); the HEF
stop (`0x0063a210`) moves the object to its manager's timed retirement
list, removes its keyed registration, and invalidates the handle.
Missing objects are a no-op. Neither script function has a `CALLSYS`
site in the 37 local PAL4 script modules. This was checked by decoding
instructions, not searching literals; the same scan found 793 calls to
`giArenaLoad`. To reproduce, run `cargo run -p csb_inspect -- --root
"$HOME/data/PAL4" --callsys giEffectPlayWithOBJ` (or
`--callsys giEffectStopWithOBJ`). This does not rule out other script
builds or native callers. Yaobow implements the position-only EFT
fallback for names without a HEF candidate or a recognized HEF strip
without its required primary blade sockets. Each object owns one
registration; replacement and explicit stop retire it without touching
other objects. EFT startup copies the object's current script position
without parenting the root. HEF strips (`Hook_Tag=1`) bind A/B and
optionally C/D (`0x648860`, `0x63bd80..0x63be06`), ignoring the EFT
repeat argument. Stop sets the shared non-emitting flag and starts a
retirement clock equal to the strip lifetime (`0x63bb10`, `0x63a28b`);
existing samples keep aging, but no new segment is appended
(`0x648a92..0x648b0a`). The manager updates the tail before expiring the
registration on the deadline (`0x630d3c..0x630d6c`). Yaobow plays and
retires these ribbons through the same mesh path as weapon trails.
For unimplemented particle HEFs it warns rather than bypassing HEF
precedence. The extracted corpus has 100 HEFs and 499 EFTs with no
matching stems, and this is not evidence of a shipped combat regression.

### Immediate field script EFT playback

The neighboring `giEffectPlay`, `giEffectPlayWithPlayer`,
`giEffectPlayWithCurrentPlayer`, and `giEffectPlayWithNPC` commands
have 3, 25, 119, and 50 call sites respectively in the same inventory.
Their handlers (`0x005d4c00`, `0x005d4c60`, `0x005d4cc0`, `0x005d4d20`)
all register an immediate EFT and discard the caller's handle. The
actor variants copy translation at the call; they don't follow the
actor or try a HEF.
All three read the actor's current `+0xac` translation directly. Yaobow
therefore snapshots the current script transform, not the world matrix
published by the last scene tick. A move followed by a play in the
same update starts at the new position and does not follow subsequent moves.

The manager stores the signed repeat count without normalization
(`0x0062ff2b..0x0062ff55`). Positive values count total plays: on
completion, the poll decrements the count, retires at zero, and
otherwise prepares the same root for replay (`0x006310fb..0x00631119`).
`-1` restarts without a decrement (`0x00630e94..0x00630ec5`);
an initial zero releases on the first poll, and smaller negative
values bypass task updates (`0x0063105b..0x006310e9`).

Yaobow starts these roots in the field scene, using the existing EFT
player, sound loader, and released-root cache. The scene drops its
roots on replacement. `M16::func7001` supplies `H_190` with a repeat
count of two, covered by the stock playback regression.

`M01::func2004` (`0x4f3c`) and `M20::func2001` (`0x11f2`) call the
NPC variant with `H_082` and count two. `H_082` has `CameraStart=1`,
an inheriting CameraObject, and authored Start/Stop camera tasks.
The field scene now passes its live view to the EFT manager and
publishes the resulting camera pose before preparing the script
effect's camera-facing draws. The stock regression observes the
camera move without losing roll and restore its pre-effect view.
Bounded GOB particle meshes also use the resulting view on the same
frame. The `H_187` fixture checks the first vertex buffer against the
post-cut axes and confirms publication draws no CRT random numbers.
Mixed field root and standard-particle scheduling is covered by the
manager regressions above; rendered original comparison remains open.
The general player also derives screen-aligned particle quad axes from
the camera published in that same frame, rather than the incoming view
axes. The camera-cut regression checks both signed quad edges, alongside
the existing point-facing particle, Billboard and SequenceAnim cases.

### Scripted actor hand EFTs

The shipped scripts have nine indexed-player attach/detach pairs and
six NPC attach and six NPC detach sites; the current-player variants
have no sites in this inventory. For example, `M06::func2002` attaches
`H_TL03.2` to player 2 at `0x10e0`, and `M19::func2002` attaches
`H_138_1` to `MN001` at `0xf70e`. These are actor-bound, unlike the
position-only `giEffectPlayWith*` commands.

Both original builds dispatch the attach handlers at
`0x005d6510`, `0x005d6560`, and `0x005d6610` to the same two actor
slots. A zero boolean byte selects `hook_ef_rhand` (`+0x520`); a
nonzero byte selects `hook_ef_lhand` (`+0x528`). The selected slot
smooth-stops its existing handle before the new hook and name are
resolved (`0x00442ef0`, `0x00442fb0`). Registration requests one play
with distance clipping disabled. The root is parented to the live
hook before Start, with local translation `(0,1,1)` and no combat
socket quarter turn (`0x00639710` → `0x00628070`). Explicit detach
smooth-stops right then left (`0x00443110`).

Yaobow keeps independent hands on the scene-owned EFT manager. An
asset regression uses Liu Mengli's original hand hooks and the two
shipped effects to verify live frame composition, same-hand
replacement, detached tails, and release to the cache.

The explicit player and current-player visibility commands both remove
the actor before any reinsertion (`0x005d2b70`, `0x005d45b0` →
`0x0051c130`). NPC visibility follows the corresponding NPC path
(`0x005d2d10` → `0x0051c670`). Both removal paths reach `0x004430b0`
and smooth-stop both hands even when the requested operation is Show.
Yaobow applies the same cleanup to these three script commands without
changing unrelated visibility setters. The asset regression checks both
Hide and Show leave independent, detached tails.

The leader setter exits when the index is unchanged (`0x00440f67`)
and does not remove the old actor when the new leader is outside the
team (`0x00440f96..0x00440fa2`). For a different in-team leader,
`0x00441022` removes the old actor through the same hand cleanup;
`0x0044102f` inserts the new one without clearing its slots. The
stock model/effect regression checks all three cases. This changes
only hand ownership, not the existing leader visibility policy.

All five `giNpcDelete` sites are in `Q06::func2027` and target
`MN012` through `MN016`, the same five names created by that function.
The model stems in creation order are `231`, `233`, `234`, `232`, and
`487`. Native creation rejects an existing actor name, takes the given
position with zero starting rotation, and inserts through `0x005d2e5d`
→ `0x0051c5a0`; deletion removes through `0x005d2e9c` → `0x0051c670`
before erasing the registry entries. Yaobow starts the first TAB clip
before attaching the optional bottom EFT and drains the deleted actor's
hand and bottom slots before removing its scene entity. The original
Q06 NPC hand attach/detach targets `MN001` in `func2002`, not these five
dynamic actors. The bottom-effect deletion test separately uses stock
model `491` as a synthetic dynamic actor rather than claiming Q06
exercises a bottom EFT.

Costume commands drain hands when they actually reload the player
model. The reload guard (`0x0043f9e0`) compares the requested model
name with the current one. Both examined executables select Garb1
models `101`, `103`, `106` and Garb2 models `102`, `104`, `107` for
slots 0–2 respectively; the all-player variants visit those slots in
order. Slot 3's model `105` is not part of this swap. The alternate
models have shipped DFF and TAB files, all with `C01` as their first
TAB entry.

On a model change, the costume caller saves the actor's current scene
registration (`+0x1f0`), calls the ordinary player removal
(`0x0051c130` → `0x004430b0` for hand cleanup), and reloads the same
actor (`0x0043f8f0`). The reload snapshots and reapplies position and
rotation. The caller restores the saved registration and reinserts
only if that registration was nonzero, then refreshes the leader
binding if the reloaded actor is the leader. A same-model command never
reaches removal, reload, or reinsertion. These branches are visible
for slot 0 of Garb2 at `0x005d5857`–`0x005d58bc` and slot 2 of Garb1 at
`0x005d5e8b`–`0x005d5ef9`. The shipped calls are in Q06:
`giAllPlayerGarb2` in `func2004`, and `giPlayerGarb1` for players 0
and 2 in `func2023` and player 1 in `func2025`. Q06's only indexed
hand effect, player 0's `H_130` in `func2029`, has an explicit detach
in the same function and no intervening costume command. Yaobow
stages the replacement model and initial pose before changing
ownership, drains the previous sockets only on a successful model
change, and preserves transform and visibility. Party control, field
sound proximity and scripted actions read the replacement actor.
Q06 `func2004` calls Garb2 at bytecode `0x1856` before `giArenaLoad`
at `0x1ef0`; `func2025` also loads a scene before restoring slot 1.
Ordinary Yaobow field transitions stage the incoming players with
the current model selections, without carrying their old entities or
hand effects across the terrain group boundary. Save restoration does
not yet persist costume selections.

Player and NPC blend-in remove and reinsert their actor at registration
(`0x005e2516`, `0x005e3827`); blend-out removes the actor when the
accumulated time reaches its duration (`0x005e23d3`, `0x005e36c3`).
These calls use the same hand cleanup as explicit visibility. The
original schedules blend-out even when the script does not wait.
Yaobow now shares the timed actor visibility path for both actor
types, keeps hand effects mounted until blend-out finishes, and
doesn't reinsert an actor when blend-in finishes. The low byte of
the sync argument controls the script wait (`0x007dbc50`). This
matches hand ownership and timed visibility.

The blend callbacks also write white RGB and a material alpha byte to
the actor clump (`0x006618c0` → `0x00661880`). Fade-in starts at
alpha zero; fade-out starts at 255. Both write opaque white when the
timer completes, before removing the actor for fade-out. The helper
uses the elapsed/duration ratio rounded to f32, then truncates the
interpolated byte (`0x00661bf0`, `0x0067441c`). Both original builds
return 178 for fade-out and 76 for fade-in at ratio `0.3f32`.
Yaobow publishes these values through the per-instance PAL4 clump
material adapter on supported renderers. The stock regression loads
all four party models, checks initial, running and completion colors,
and verifies the other instance keeps its own colors.

Actor blend constructors leave the task's replacement key at `-1`
(`0x007dbc50`). The manager (`0x007dd110`) doesn't replace unkeyed
tasks: both original builds appended three same-actor task records
in submission order. Both builds' update walk (`0x007dcae0`)
visits the vector from the beginning and, after retiring a task,
shifts later tasks down and visits the successor in the same pass.
Yaobow likewise retains concurrent blends and their independent
completion tokens. A stock model test checks
that a later blend can write the same material without cancelling
the earlier blend-out's removal. Windows rendered acceptance remains
separate.

The shipped `giMSTBlendIn`/`giMSTBlendOut` commands (14 and four sites
across M12–M14) also schedule unkeyed clump fades. The fade-out callback
restores opaque white and removes the monster when elapsed time reaches
the duration (`0x005e6a10`); fade-in removes and reinserts at registration
before publishing zero alpha (`0x005e6b10`). Monster removal drains
both hand slots via `0x0051c710` → `0x004430b0`. Yaobow runs these
visibility, alpha and ownership transitions in the scene even if the
script doesn't wait. Fade-in requests `C01`, falling back to `Z01`
(`0x005e6be6`–`0x005e6c1f`). The M14 targets `m14-08-01` and
`m14-08-02` share actor model `466`, whose animation table has
`Z01` but no `C01`. The animator wrapper (`0x00443890`) compares
the requested name to the current clip (`0x00668f30`) case-insensitively
and returns success on a match without changing playback. Insertion
sets the end-of-clip loop flag (`0x0051c5f6` → `0x00668e00`, read at
`0x0066831a`) without changing the current clip. For model `466`, the
missing `C01` lookup leaves the animator untouched, and the `Z01` fallback
preserves its clock if already selected. The field-monster factory calls
the `0x00430ab0` constructor (`0x004378bd`), which installs the `0x00843c84`
animator table.
The native animator loader selects the first entry in the model's `.tab`
and publishes that clip at time zero (`0x006688b9`–`0x006688d8`).
Of the 95 distinct models in extracted field-monster placements,
80 list `Z01` first and 15 list `C01` first. Yaobow initializes this
authored clip when loading a field monster so its attached effects follow
the animated hook from initial map insertion, without waiting for a script
show command.

The native pursuit/return updates keep `Z02` or `C03` if either is
already selected; otherwise they try `Z02`, then `C03`
(`0x004330b7`–`0x00433108`, `0x004331fd`–`0x00433254`). Return
settlement keeps either idle, or tries `C01`, then `Z01`
(`0x00433182`–`0x004331eb`, `0x00433d75`–`0x00433dc6`). The direct
selection publishes the new pose at time zero (`0x00668a4b`–`0x00668a82`).
Yaobow applies those clip choices to its pursuit and return transitions
without restarting the bottom EFT; this does not change field AI movement
or reproduce native scheduling frame-for-frame.

Yaobow preserves the selected idle on repeat fade-in. In both original builds,
`0x00668ab0` initializes separate interpolation buffers for the old and
new clips at time zero (`0x007b4670`) and sets the duration and remaining
time to `0.5`. This is not a crossfade between two advancing clips:
`0x006682e4` bypasses normal clip advancement during the transition.
The update blends the two fixed samples with destination weight
`1 - remaining / duration`, then subtracts the speed-scaled frame delta
(`0x006683ae`–`0x006683d3`). If the remainder is zero or negative, that
same update publishes the destination at time zero and clears the
transition (`0x006683e3`–`0x00668405`); it does not carry overshoot into
the new clip. Yaobow applies that transition to field monster fade-ins
when a different animation is already loaded. Explicit show still
selects the idle without a blend.

The same actor table has a separate bottom-hook effect slot at actor
`+0x53c`. On insertion, `0x0051c612` passes the actor's model stem
(`+0x0c`, populated by `0x006650a3`) and repeat `-1` to `0x00443200`.
It requires the `hook_ef_bottom` frame cached at `+0x530`, replaces
any prior handle, enables distance clipping, and binds at local
`(0,1,1)` with a positive 90-degree X rotation before starting.
Removal via `0x0051c746` smooth-stops this slot through `0x004432d0`,
separately from the two hand slots. The 104 extracted `mstInfo.mst`
files had 131 placements matching the 15 numeric EFT templates in
`Effect.cpk`; for example, M09/1 `cloud01` and `cloud02` independently
play `491.eft`. NPC insertion after `giSetNpcVisible` uses the same
registration (`0x005d2d5a` → `0x0051c5a0`); NPC removal invokes the same
bottom-slot cleanup through `0x0051c6b1`. The NPC factory's distinct
`0x00843db8` actor table uses the same slot functions. Ten placements
across the 195 extracted `npcInfo.npc` files match the numeric EFT
templates. The Q10 regression covers visible NPC `4002` (`463.eft`) and initially hidden
NPC `4024` (`491.eft`). Yaobow starts the optional effect on field-monster
and NPC insertion, including initial map spawn, and retires it on hide,
monster defeat, or map replacement. A missing model-named EFT or hook
does not start an effect.

For a full terrain reload, both original builds rebind the field group
at `0x00518d67` → `0x0062f210`, which clears attached roots and detach
tails before gameplay actor registration. Both direct callers of
gameplay loading call the terrain loader first (`0x0051ad19` then
`0x0051ad2e`; `0x0058e92e` then `0x0058e93e`), including when a
gameplay sub-block is passed separately. NPC and monster registry
removal separately calls each live actor's reset (`0x0043bea9`,
`0x004373b9` → `0x00441f40`) before deletion. That reset smooth-stops
valid hand and bottom handles; the shared destructor (`0x00441e20`)
only invalidates the handle wrappers. Yaobow stages actor and GOB effects
without starting them, then retires the outgoing group before starting
the replacement block's effects. This lets the replacement reuse
outgoing roots and leaves the active field untouched if staging fails.

The generic monster attach/detach commands have no calls in the
37 shipped CSB modules inspected.

Despite its name, `giMonsterSetHide` inserts on a nonzero boolean
byte and removes on zero (`0x005d47b8`–`0x005d4860`). Its insert
path does not drain hands. `giMonsterSetVisible` removes in both
branches and reinserts only on nonzero (`0x005d5209`, `0x005d5281`,
`0x005d5291`), so both branches drain hands. Both commands resolve
field monsters, not NPCs. Both show paths request the same `C01`
then `Z01` idle, but only when neither is already selected
(`0x005d47cb`–`0x005d4816`, `0x005d5214`–`0x005d525f`).
Yaobow keeps the current idle clock on explicit show and repeat fade-in.

In both examined executables `giPetShow` converts the low argument
byte to a request flag on the dedicated pet singleton (`+0x654`),
calls removal (`0x0051c270`), then resets the old model through the pet
vtable. Removal requires a live scene and model and drains the pet's
hand slots at `0x0051c2af`. A show request builds actor `PAL4Pet` from
model `339` and inserts it only for leader slot 0
(`0x005d7b22`–`0x005d7b6a`). The follow binding (`0x0043da50`) starts
from the leader's rotation and position with the pet's own `+0xdc`
value doubled as a Y offset; it is not a permanent skeleton socket.
The owner's on-frame callback (`0x0043d820`) checks both requested
visibility and scene registration before updating, and delegates
normal following to `0x0043db80` when `+0x660` is zero.
That branch requires a registered leader, compares horizontal
distance to leader `+0xec`, and retains idle `C01` at or inside the
threshold. Outside it, the pet moves toward the elevated target with
speed `20 * (distance - threshold)`, clamped to at least 1 and to a
mode cap of 80, 169, or 249 units per second; it selects `C02`
without restarting it on consecutive follow frames. This does not
describe the separate authored movement branch used when `+0x660`
is nonzero. Actor initialization copies the merged DFF sphere radius
from `+0xdc` to the default threshold `+0xec`. The ordinary leader
controller initializes mode 1 (`0x0042721b`), giving the pet a
169-unit cap.

The two shipped calls are show in `M09::func3001` (bytecode `0x5854`)
and hide in `Q06::func3004` (`0x5f32`). Model `339` has bottom and
chest hooks, but no named hand hooks; no shipped script hand attachment
to the pet has been established. Yaobow keeps the request in the field
VM and the live pet in the scene. The script and leader refresh retire
the prior actor and drain any owned hand effects, and only slot 0
can recreate it. Ordinary scene changes keep the request without
carrying over the pet's old entity or EFT roots.

The shipped `portrait.xml` `BtnRun` callback (`0x00479260` →
`0x00479270`) cycles Run → Fast → Walk → Run. Both binaries route
the selection through `0x00423cb0` to `0x00427dd0`: leader nominal
speeds are `169.9` times `1`, `1.5`, and `0.4`. The pet reads the
same controller mode via `0x00423d30` but uses its separate caps of
169, 249, and 80. Yaobow wires the stock HUD button and its authored
icons to both controllers, retaining its existing movement ramp and
collision handling. This does not implement the separate authored
pet movement branch or prove a shipped live caller for that branch.
Native fast mode also requests a one-play `flash` EFT and parents it
to the leader model after start (`0x00425f20`); leaving/reselecting
Fast stops that controller handle immediately. The movement setter
bypasses this request during timed Walk and refreshes it when the
saved mode is restored. Yaobow makes the same resource request,
tracks the attached model, and retires the old handle on replacement.
No `flash.eft` was found in the extracted tree or the original local
CPKs, so the control path is covered with an injected test definition
only; the shipped visual is not reproduced by a substitute.

`giArenaReady` (`0x005d24a0`) reaches the pet reanchor at `0x005d27ea`
in both executables. With a bound leader, `0x0043dad0` copies its
current position and rotation without rebuilding the pet or retiring
its effects. Unlike initial binding, this uses twice the **leader's**
sphere radius for elevation, also replacing the follow offset at
`+0x664`. Yaobow handles this only on `giArenaReady`, not each script
move or `giArenaReadyRestore`.

### M09 special-touch minigames

`M09::func7001` calls `giEnableSTS(2)` and `func7002` calls
`giEnableSTS(3)` (`0x005d7ea0` → `0x00426760`). Both open the modal
`RepeatGameWindow.xml` and freeze the leader pose. This is separate
from `giStartPuzzleGame`. The
pointer moves **horizontally** from local X=14 to X=269 at a progress
rate of about two thirds per second (`0x004a1b50`); the result reads
the published X and admits 133 through 153 inclusive (`0x004a1bd0`).
The restored import names identify `EventKeyDown` (Enter) and
`EventMouseClick` (left button). A timeout closes at progress 1.

The controller unfreezes animation and retires the previous status
handle before choosing a result. Both modes play `WA32.wav` on
success. Mode 2 failure (`0x00426a67..0x00426b15`) subtracts 25%
of the leader's max HP via the ordinary hazard damage path, clamps
HP to at least 1, and plays one `H_188` without a separate result
sound. Mode 3 failure (`0x00426968..0x00426a25`) plays `WA29.wav`, requests infinite
`H_189`, and forces Walk for 20 seconds. Repeat failures replace the
effect but do not extend an existing timer (`0x00426340`).
`0x004264e8` updates only the root translation from the current leader;
expiry restores the saved movement mode and smooth-stops the handle.
The setter keeps Walk and refreshes the HUD during active status
(`0x00423cb0`). Yaobow clears the transient state on scene replacement.
Native frame ordering at the input/timeout boundary and visual
comparison against the running original remain unverified.

`M09::func7003` calls `giEnableSTS(1)`. It opens the modal
`ClickGameWindow.xml` instead, starts the shared obstacle DoT
(immediate 7% max HP, then every 2 seconds until expiry at 30),
replaces the shared status root with indefinite `H_212`, and
plays `WA30.wav` (`0x0042682a..0x004268f5`). The click window adds
the f32 constant `0.02777777798473835` to the fill on Enter
**key up** or left mouse click; 36 confirmations reach full width.
The window also closes at 30 seconds (`0x0049f080..0x0049f156`).
Normal closure stops the remaining DoT, unfreezes animation,
smooth-stops the effect, and plays `WA31.wav`, regardless of how
the window closed (`0x00426ba8..0x00426be1`). The bar uses the
authored energy sprite. The `kuaisuanniu` button plays the two
0.1-second frames in `kuaisuanniu.seqimage`. `OIRAMLOOK.dll`'s
`OLStaticSequence::updateSelf` (`0x1010f7e0`) runs the sequence clock
(`0x100fe760`): it selects the first cumulative frame end strictly
greater than the stored phase, subtracts at most one period per
pulse only when the phase exceeds the period, and retains the
published image when no frame matches. An instruction probe confirmed
the exact frame boundaries and the behavior after a late pulse. Both
original builds attach/detach the existing dialog without rebuilding
its sequence (`0x0049f030`, `0x004bad80`); the CEGUI time pulse only
traverses the attached window tree. Yaobow preserves the phase across
reopens and uses the authored images and durations. Running-original
visual acceptance remains open.

Both original builds update the shared status before polling dialog
closure (`0x00424423`, `0x0042442b`). The position write at
`0x004264e8` therefore precedes the close path's smooth stop; the
`H_212` tail keeps the leader's closing-tick translation. Timed Walk
expiry instead stops the current handle at `0x004264bd`, before the
position update, so the `H_189` tail stays at its last sampled anchor.
The stock asset regressions cover both orders with a moved leader.

RenderWare sets the main-thread x87 precision control to 24 bits
(`0x00695457` → `0x00841404`) and restores it at device close
(`0x00695cbe`). With that setup, both original binaries publish X
exactly `133` from stored pointer progress `0.375` and delta bits
`0x3e0cccc8`; wider intermediates put X just below the valid window.
Both original timers also close at `29 + next_down(1)` (click) and
`19 + next_down(1)` (timed Walk), because the sum rounds to the
deadline before comparison. Yaobow uses single-precision operations
for those M09 paths. This verifies the arithmetic, not event dispatch
ordering in the running original.

In the ordinary field frame, both originals run the leader status poll
(`0x00440d47` → `0x00424340` → `0x00426900`) and then the field EFT
manager (`0x005199a8`) before updating the GUI (`0x0058e155`).
The GUI's late window update (`0x004beadb`) can hide a timed-out
window in that frame, but the field owner will not resume the actor,
resolve the penalty, or stop `H_212` until the next status poll.
Yaobow keeps this separation. Event-driven closure is still read by
the field poll without waiting for the GUI clock. Exact delivery of
Windows input messages still needs live comparison.

All three modes notify `palMonsterManager` on modal entry
(`0x00437630`). In both binaries, `0x00433040` suppresses new chases
and sends an ordinary chasing monster through the return-home setup
(`0x00433bd0`); it does not freeze every monster animation. Closure
clears the suppression (`0x00437690`). Yaobow hands existing pursuits
to its return path immediately and lets returning monsters move even
inside contact range while encounters are blocked. The shipped
`M09/1` cloud-monster fixture checks that the `491` bottom effect
stays registered and follows its socket across the return.

### Authored field GOB effect coverage

`cargo run -p pal4_gob_inspect -- --root "$HOME/data/PAL4" --effects`
inventories type-8 GOBs independently of runtime admission. The local
copy has 1,329 entries in 173 of 362 enumerated blocks, with 144 authored
names. Repeat counts are `-1` on 1,173 entries, `1` on 155, and `2` on
one. The three bounded adapter names (`H_077`, `H_168`, `H_187`) account
for 16 entries before applying their metadata gates. The most common is
`H_075` (102 entries), including `M16/1`'s `effect002`.

All but two entries have a matching EFT basename in the two script
directories; the exceptions are `M15/1`'s `effect01` and `effect02`,
which both name `066`. This inventory does not establish full resource
resolution inside each EFT. GOB registration differs from the
position-only script path: native activation sets a live frame on the
deferred handle (`0x0059bc83..0x0059bc93`) before starting it. Disabling
the GOB smooth-stops that handle (`0x0059bca0..0x0059bcb3`).

The generic fallback uses the same scene-owned EFT player as field
scripts, without replacing the three bounded adapters. Native GOB
registration passes signed repeats (default zero) and overrides the root
`DistanceClip` flag (GOB default on; `0x0059bbd1`, `0x0063034e`). Both
originals pass local translation `(0,1,1)` and attach the resulting root
as an ordinary child of the live GOB frame (`0x00628070`). Unlike a
combat socket attachment, it has no extra X-axis quarter turn. The
bounded strip, dust, and wall adapters use the same local offset in
their live and detached frames. Re-enable
hard-stops the prior attached root; disable detaches at the last world
matrix and drains, and object teardown hard-stops an attached handle
(`0x0059b760`). The activation save uses explicit `STORE` independently
of the separate `effect-saver` callback.

The stock M16 `H_075` test observes geometry, live translation/rotation/
scale, replacement, detached retirement and scene teardown. The stock
M07/4 and M14/3 regressions cover mixed bounded/general scheduling.
These cases do not verify all 144 resource graphs or replace rendered
comparisons against the original.

The field resource audit loads every distinct nonempty EFT name from
EFFECT8 GOBs and recursively resolves explicit texture, clump, and
sound references. It found one lookup defect: `HW_103`, `H_103`, and
`H_112` use a GBK filename, `HY\smoke2 拷贝.png`. Lossy UTF-8 decoding
made the corresponding shipped DDS unreachable. The EFT decoder now
preserves the filename without changing byte-sensitive object or
task keys. All 186 distinct explicit resource references in the 143
loadable field roots resolve. The authored name `066` has no exact
script basename. The native GOB forwards the stored name as-is
(`0x0059bc34..0x0059bc5f`); deferred registration's optional
uppercasing does not add a prefix (`0x00630224` → `0x00641550`).
The cold name lookup passes that key to the loader (`0x0062c133`,
`0x0062c246`) and returns on a miss, so `H_066` is not a justified
substitution.

### Field save-point interaction

The EFFECT8 examine callback (vtable `+0x50`, `0x0059b930`) reads `effect-saver`
and requests state 9 (`PALIV_GAME_SAVE`). State entry `0x0058f070` sends
the same `show_save_ui` event as the portable save item (`0x00473776`),
but enters from the field, not from Property. It displays the standalone
`savewindow` layout with no Property underlay or inventory transaction.
State exit (`0x0058f110`, dispatched via `0x005b5b15`) restores party HP
and MP and plays `H_XS027` once at the leader. The GOB's looping marker and
the one-shot recovery EFT have independent lifetimes.

The standalone field save state's tick (`0x0058f0d0`, vtable slot
`0x00849650` in both local builds) polls the window and returns to
adventure on close without calling the scene or field EFT update.
Yaobow likewise leaves active and detached field effects at their
current playback positions while that window is open. The ordinary
Property state also freezes the adventure group: `giOpenSystemUi`
switches to state 2 (`0x005d60c1..0x005d60cc`), whose tick
(`0x0058f400`, vtable slot `0x0084a43c` in both builds) advances UI
and updates the effect group on the UI singleton from `0x004bb0d0`.
Adventure instead passes its distinct scene group from `0x00522460`
to the updater. Yaobow pauses only the field group under Property,
including the portable save dialog and the return to its underlay.

Standalone save still renders the field scene (`0x0058eed0` →
`0x005197f0`), including its EFT draw pass (`0x005198d4` →
`0x00522890` → `0x0062f4c0`). Property instead calls that draw routine
with its UI singleton (`0x0058f3dd` → `0x004beb40`). This matters for
Thunder: a visible, in-range ribbon at the refresh boundary consumes
CRT draws on each render (`0x00649790`), independently of the paused
update clock. Yaobow prepares field draws under standalone save without
advancing tasks or emitters; Property and portable save do not prepare
them. A stock `HW_XS013` fixture checks repeated draw-time CRT consumption,
frozen playback, and exclusion from both Property and portable save.

The local corpus has 72 saver entries, including M01/1 `save1` (`H_065`,
radius 60, height-limited). The field trigger uses the GOB's active state
and examine range. The save-only window closes to adventure and plays
the recovery cue on close, including cancellation, not merely when a slot
is written. Original Windows rendered UI acceptance remains open.

### Weapon HEF strips

Yaobow's strip reader now requires the native tag and a positive authored
lifetime, preserves native low-byte colors, and selects additive blending
only for positive `Attr_StripSystem_AlphaBlend`. Playback no longer
clamps valid authored lifetimes. The original strip initializer
(`0x648860`) resolves `hook_blade_a` / `hook_blade_b` or
`hook_blade_c` / `hook_blade_d`, depending on its endpoint selector.

The weapon HEF reader (`0x0063bb68..0x0063bd18`) accepts integer or
float records for its numeric fields. Native execution with only
property lookup substituted confirmed tag `1.75` is accepted as 1,
blend `0.99` is off, integer lifetime 2 becomes `2.0`, and colors
retain the low byte of the truncated integer. Omitted color channels
default to 255. All 25 shipped `DG` files use integer tags, blend flags
and colors and float lifetimes; the alternate encodings are exercised
by a synthetic regression.

Equipment setup (`0x529c90`) registers the strip on the attached weapon,
not at melee action start. The wrapper requires the A/B pair (`0x63bd87`);
it creates an independent second ribbon if C/D also resolves (`0x63bdf9`).
The combat loader resolves all 27 authored equipment references from
their actual hand models and textures. Eight have both pairs. In
particular, the dual-sword UI preview model is not the equipped DFF.

The original role enables the incoming model's weapon owners and disables
the outgoing model's owners on alternate-model entry and return
(`0x0053938e..0x005393c3`, `0x00538dd9..0x00538dfe`). Equipment is
attached to the alternate by `0x00539800` and its weapon setup reaches
`0x00529c90`; hiding the outgoing model stops its HEF handles
(`0x00529fe0..0x0052a034`). Yaobow installs the same equipped weapon
and trails on each alternate's own hooks. A return resets the newly
shown model's strip history; replacing an alternate retires the old
strip instances. The shipped sword `3505` / `DG-01` regression covers
live blade motion on `101` and `101T01`, return, reuse, and replacement
by `101T02`.

The strip update (`0x6489e0`) stores both hook world positions, ages the
first sample immediately, and keeps its last admitted positions after
history expires. It appends a new full-life sample when a previous
endpoint is outside the strict rounded bounds described above; the
equipment wrapper sets no fixed sampling period. A native instruction
probe substituted the frame getters and list allocator to verify first
sample aging, stationary expiry, and movement after expiry. Yaobow now
samples the published armature/socket transforms and renders adjacent
world-space samples instead of a target-directed swing arc. The original
renderer (`0x648d20`) walks newest to oldest, uses half-texel offsets and
authored alpha scaled by remaining sample life. Normal DynamicStrip
calls the same writer (`0x60e472`). At `0x648ea5..0x648ed0`, the writer
multiplies the rounded reciprocal of life by the rounded product of
remaining time and authored alpha, then truncates. Executing the
original RenderWare precision setup, writer and CRT conversion in
both builds gave 128 for a fresh sample and 64 at half life with
life `0.03` and authored alpha 128. The extended 64-significand-bit
mode instead produced 127 and 63. A second probe at life `0.03`,
remaining bits `0x3bff9724` and authored alpha 100 yields byte 26
in runtime mode, but 25 in both wider modes. The asymmetric vertex
alpha assignment is unchanged.

The original weapon visibility toggle (`0x529fe0`) releases the equipped
handles on hide and rebuilds them on show; it does not preserve stale
history across the change. Emulation of the toggle with equipment
operations substituted verified that repeated show/hide commands are
no-ops, but hide followed immediately by show releases and rebuilds.
Combat tracks real visibility transitions from animation events, so
even a `wphide`/`wpshow` pair between two ribbon updates restarts the
motion baseline. A shipped dual-ribbon weapon regression verifies both
the same-tick reset and preservation on redundant `wpshow`.

The manager draw entry calls the equipped-hook pass at `0x62f54e`
before the ordinary and final EFT lists (`0x62f566`). The hook pass
walks the handle tree (`0x6318fb`) in key order and dispatches draw
slot `+0x10` (`0x631912`). Registration assigns increasing handles
(`0x630641..0x630662`); show after hide creates a fresh handle. A
native traversal probe with two handles observed A/B, C/D, the
second handle's A/B, then entry into the ordinary EFT lists. Combat
assigns weapon ribbons an earlier generic transparent pass than
Clumps; a fresh show reorders them using the animation event sequence,
while redundant show leaves their keys unchanged. Live-original render
comparison remains open.

### Combat particle drawing and alpha publication

The particle draw wrapper (`0x00613550`) applies group `DistanceClip`
to the emitter frame's world origin, not to individual particles.
Both PTank and point-mode rendering dispatch after this gate
(`0x006453a0`). The separate update wrapper (`0x00613520`) does not
test the distance. Native emulation covered five cutoff cases in
each mode and verified update admission in all ten. Combat applies
the same check to the mesh and overlay fallback without stopping
particle emission, movement or aging.
The bounded `H_187` walls also use the published field camera to
clip at each live or detached emitter origin. Their EFFECT8 flag
enables the gate even though the EFT definition has `DistanceClip=0`;
the bounded dust and strip entries explicitly disable it.

Positive `Attr_Prt_Is_Point` selects emitter mode 1 (`0x6130a8..0x6130cd`,
`0x6131f5..0x613200`), the per-particle geometry path, not hardware
point sprites. Mode 0 uses RenderWare PTank. Both render-data writers
(`0x64592f..0x645ac8` and `0x645bed..0x645d82`) subtract `age / life`
from one, multiply the stored factor by the quantized alpha byte, then
truncate to an integer. The running game's `0x007f` control word rounds
both the ratio and the final product to 24 significand bits before
their consumers. In both original executables and both render paths,
the boundary fixtures publish 38 and 133 at runtime instead of the
CRT mode's 37 and 132. With auto-alpha disabled the factor is one.
Combat quad and overlay publication share the runtime rounding.
The shipped mode 1 facing adapters are
described below.

The PTank writer uses the low byte of `trunc(channel * 255 + 0.5)`,
not a clamp (`0x6459a8..0x645ac8`). Both original builds returned
`[63, 193, 128, 254]` for synthetic RGBA `[1.25, -0.25, 0.5, 2.0]`
at 24-, 53-, and 64-bit x87 precision. The bounded field PTank now uses
the same byte conversion as combat; the regression checks the packed
color on all four vertices. The probe does not establish a live x87
precision mode or a stock color outside the bounded adapters' range.

`Attr_Prt_Axis_XZ` is stored at emitter `+0x90` (`0x6130d2..0x6130fe`,
`0x6443b7`). In both owned builds, the point-mode initializer reads it
when constructing per-particle geometry (`0x645568`, `0x645588`);
the PTank initializer and draw callback (`0x6453c0`, `0x6465a0`) do not.
The bounded `H_187` emitters `lz2` and `lz2.1` author this flag but use
PTank. Their quads now remain in the camera plane instead of locking
to world up. The shipped wall fixture checks both meshes with a
pitched camera.

### Shipped point-mode particle orientation flags

The particle decoder retains `Is_Point`, `Is_Billboard`, `Axis_XZ`,
`Axis_FacePoint`, and `Strip` from the `Attr_Prt_` fields, testing
the integer readout for `> 0` (`0x613070..0x613200`). The native reader
truncates float properties before testing the sign (`0x5f3510`).
Of the 251 point-mode nodes in 499 extracted EFTs, 192 enable
both `Is_Billboard` and `Axis_FacePoint`, 55 enable only `Axis_FacePoint`,
and 4 enable only `Is_Billboard`. None enable `Axis_XZ` or `Strip`.

The billboard flag is inverted when passed to the emitter constructor
(`0x613239..0x61324b`); it is not a direct switch for ordinary
camera-plane billboarding. With `Strip` clear, `0x641e90` selects
`0x641fe0` when the authored billboard flag is clear and `0x642630`
otherwise. The `Axis_FacePoint` setter (`0x647370` → `0x641c10`)
changes both the quad's transform sequence and its native cull mode.
Native instruction tracing with substituted RenderWare helpers
confirmed a -90-degree X rotation in both adapters when the flag is
set, but the concatenation order differs.

Combat now uses these two non-strip `Axis_FacePoint` paths for its
3D quads. With `Is_Billboard` set, `0x642630` builds its basis from
the particle towards the emitter frame's world origin, scales the
unit quad, spins it in degrees around Z, and rotates it -90 degrees
around X before applying that basis. With `Is_Billboard` clear,
`0x641fe0` builds the basis towards the camera eye and applies the
X rotation before the Z spin and scale. The nonuniform scale makes
the two transform orders visibly different. The camera-facing adapter
uses the camera frame's up vector (`0x64230f..0x642364`), while the
emitter-facing adapter uses world Y (`0x642981..0x6429a9`).

The remaining four point nodes (`CA43`, `CA44`, `CA45`, and
`H_B05_X01.1`) all set `Is_Billboard` but clear `Axis_FacePoint`.
Their `0x642630` branch scales and spins the quad in the emitter-facing
XY plane without the X rotation. `0x641c10` selects back-face culling
(mode 2, passed to RenderWare state `0x14` by `0x647a50`).
The native template writes TL/BL/TR/BR and emits triangles `(0,1,2)`
and `(1,3,2)` (`0x64772b..0x647849`). In Yaobow's TL/TR/BL/BR order
those are `(0,2,1)` and `(2,3,1)`. Only this one-sided particle path
uses the translated winding and back-face culling. The corner regression
also checks that both triangle normals point toward the emitter, and
the PAL4 shader's Vulkan readback checks that the front is drawn and
the reversed side is rejected. This covers the three facing variants
observed in the extracted corpus, not the unobserved strip/XZ
combinations or live original-game visual acceptance.

For the stock non-strip nodes, the point frame stays detached: its
modeling and world bases match, so `inverse(world) * modeling` does
not rotate the draw basis. The adapters still run the RenderWare
normalizer after conversion, publishing right and up normalized twice
and forward normalized three times (`0x642496..0x6424f3`,
`0x642adb..0x642b38`). Running the complete draw adapters with clean
frames, the original frame and matrix routines, synthesized lookup
tables and both Windows SSE vector backends gave the same game-time
results in both dumps. With direction bits
`[0x400a0cc1, 0x411f2f99, 0xc0d0a8e9]`, camera up `(-0.8,0.6,0)`,
size `(2,4)` and spin 30 degrees, the camera-facing quad's first
matrix axis is `[0xc01c3b19, 0xbe08edc0, 0xbf817a73]`, not the
CRT mode's `[0xc01c3ef7, 0xbe08c63a, 0xbf817578]`. The regression
checks all four corners for that branch and both emitter-facing
branches in the stock, non-XZ case.

For `Axis_XZ=1`, both detached adapters use world Y instead of the
camera's up vector or the recomputed up axis. The emitter adapter
reverses the horizontal cross product and repeats normalization twice
after frame conversion; the camera adapter normalizes its converted
basis once. `Axis_FacePoint` selects which plane receives the quad:
the XZ-locked camera branch uses positive forward for the rotated
quad's Y axis, while the emitter branch uses negative forward inside
its scale-then-spin sequence. With FacePoint clear, both branches use
the native one-sided cull and triangle order. With the previous
oblique direction, camera up, size and spin fixture, both dumps and
both SSE vector backends returned first-axis bits
`[0xbfd27fd3, 0x40000000, 0xbf0b4450]` for XZ camera-facing, and
`[0x3fbba938, 0xbf52adfc, 0x3f8aac3a]` for XZ emitter-facing
with FacePoint set. Synthetic quad regressions check both FacePoint
values in each adapter. No extracted stock point node enables XZ.

`Strip=1` instead dispatches to `0x641f80` before either facing
adapter (`0x641eac..0x641eb5`). That routine does not fetch a camera
or normalize any axes: it replaces the quad's local matrix with
Z spin followed by XY size. Both dumps publish first and second axes
`[0x3fddb3d7, 0x40000000, 0]` and `[0xbf800000, 0x405db3d7, 0]`
for a 30-degree spin and size `(2,4)`, at both control words.

The standard reader (`0x6131be..0x6131f2`) sets emitter `+0x36` from
`Attr_Prt_Strip_Twice`: positive after integer conversion, default one.
Birth (`0x646cdf`) skips transformation for ordinary inheritance
(or the native star guard); otherwise it uses the modeling matrix
with Twice clear and the world matrix with Twice set. Displacement
(`0x645195`) and radial target (`0x647220`) give point-strip precedence
over ordinary inheritance: Twice clear transforms using modeling
(vector and point, respectively), and Twice set uses the values as-is.
With modeling scale `(2,3,4)` and translation `(10,20,30)`, world
scale `(2,6,4)` and translation `(110,240,330)`, and input `(1,2,3)`,
both dumps stored uninherited births at `(12,26,42)` and
`(112,252,342)` respectively. Inherited births stayed `(1,2,3)`.
Both coordinate modes and inheritance settings also agreed through
displacement, radial motion and local center publication.

Initialization parents the point frame to the emitter
(`0x6455be..0x6455d6`) and the geometry frame to the point (`0x641de5`).
Publication skips the ordinary inherited conversion (`0x645c04..0x645c47`)
and writes the stored position to the point frame. The draw size
is divided by the base primitive dimensions (`0x645d8d..0x645dfb`);
the standard point constructor starts with unit dimensions
(`0x6454ee..0x6454f6`). Running the placement and strip draw adapters
and composing their frames with `0x8412a0` yielded world center
`(-82,268,546)` and quad axes `(-12,3.4641016,0)` and `(-20.784609,-2,0)`
in both executables for local center `(14,32,54)` and a rotated,
nonuniformly scaled emitter. Combat uses this parented path for the
mesh and overlay center. No extracted stock point-strip asset was
found; live rendered acceptance remains unverified.

### Combat particle pre-render warm-up

The particle reader stores `Attr_PreRender_Time` as an f32 on the
wrapper at `+0x58` (`0x61300e..0x61303c`); `+0x5c` holds the
child emitter. The start loop (`0x629880`, virtual call `0x6298b0`)
invokes the particle's `0x610a00` adapter before enabling the task
group. It tests successful emitter initialization (wrapper byte
`+4`), not visibility (wrapper byte `+6`, checked by the normal
update). A strictly positive duration runs 500 normal emitter steps,
each a double product of the authored f32 duration and the native
f32 `0.002` constant. It passes suppression flag zero, so births
and aging run normally. Zero and negative values do nothing.

Combat applies the steps once at playback setup before task updates,
using the placed emitter frame and the same CRT stream as regular
particle simulation. The immediate root registration path
(`0x62fcf0`) warms before assigning the handle (`0x62ff1b`).
The deferred path (`0x630170`) lets callers set placement, then
`0x639a10` starts the effect synchronously. The combat monster
entry cue sets translation before starting (`0x53d409..0x53d43c`);
the boss attachment similarly binds its frame before `0x52e2db`.
Yaobow now completes root warm-up before returning from registration,
after installing the initial pose. Automatic looping replay warms on the prepare
frame, before the new group's first task tick (native root calls
`0x630ec5` and `0x631119`, nested update call `0x60fb7a`).
An explicit nested `PlayEffectTask` (`0x61f010` → `0x60fc90`
→ `0x60fd05`) also warms synchronously before the parent advances
to its next task. A duplicate Play does not warm again, and a
later immediate Stop discards the particles but not the CRT draws.
Showing an emitter does not rearm it. Warm-up advances neither the effect clock
nor visibility. An instruction probe executing both the original
warm-up loop and particle aging produced f32 age bits `0x408ffffc`
for a 4.5-second warm-up with one live 10-second particle; the probe
substituted only frame lookup and render-data publication for that
fixture. The extracted 499 EFT files contain 461 positive authored
values across 154 files, with a range of 1 to 25 seconds. Resolving
object bindings (including repeated references and embedded effects)
gives 548 task-bound occurrences. Broader battle/field CRT
interleaving and live original-game comparison remain unverified.

The ATB-ready `jdg` effect uses a different placement path. Its caller
unprojects `(750,110)` at depth `300.1` into **camera coordinates**
(`0x0054cd8d..0x0054cdfc`, `0x005e8d70`) and starts the root with that
translation. Only afterward does it attach the frame to `CombatCamera`
(`0x0054ce16..0x0054ce32`). Both original unprojection routines returned
`[-108.76731, 78.726814, 300.1]` for an 800×600 raster and horizontal
view window `tan(22.5°)` in the earlier probe; the helper uses that
horizontal window for both axes. With the window set to the f32
reciprocal of projection scale `2.4142137`, executing both builds
after startup gives `jdg` camera-coordinate bits
`[0xc2d988db, 0x429d7420, 0x43960ccd]`. The helper multiplies the
pixel offset by depth and twice the window, then divides by the
raster extent, rounding at each step. The shipped effect has a
two-second warm-up and uses inherited
particle frames. Yaobow now warms the detached root before enabling its
camera parent, then composes the root with the live camera rather than
turning and pinning the effect at a world position. The asset regression
rotates and translates the camera and checks that existing particles
follow it.

The rail subscribes to both `me_can_take_action` and `re_can_take_action`
(`0x0054a5d0`). Normal monster and role callbacks run round-start work
first (`0x00530c6f`, `0x005379f1`) and skip publication if that actor
is dead afterward. The rail itself accepts monster slots below six and
role slots below three (`0x0054cca2..0x0054ccbf`). Yaobow starts `jdg`
only after round-start effects for a surviving actor in an active slot.
The earlier `TurnReady` event still resets presentation action context
before status changes or triggered skills. The role callback also bypasses
the normal ready publication in Quick Combat when its round counter is
already at least 50 (`0x005379c4..0x005379ec`); the normal increment would
occur later at `0x0052b5ee`. Both original callbacks took the bypass at
counts 50 and 51 in Quick Combat, but not at 49 or outside that mode.
Yaobow applies the same gate to the sparkle without changing simulation
settlement or the monster rail.

### Combat MT and CRT are independent native random domains

Tracing actual hit rolls (`0x57cc00`) and initial ATB
(`0x527fc6`) corrects an important ownership assumption: they call
`0x407400`, **not** CRT `rand` at `0x6751e8`. This is a separate
process-global MT19937 generator with 624 words at `0x8dd5b8` and
index at `0x8a2778`. Emitter-construction `srand` does not reset this
combat MT state. Shared ownership must preserve both native domains,
not merge gameplay into the EFT CRT stream.

Seed routine `0x4073c0..0x4073fc` stores the low 32-bit seed then
initializes each next word as `previous * 69069` modulo 2^32.
This is the legacy recurrence, not modern MT19937 initialization.
The lazy uninitialized-index path uses seed 4357. Explicit seed zero
is preserved, including its all-zero stream. Twist/tempering are
the standard 624/397-word MT19937 operations. `CombatRng` now uses
these operations instead of xorshift64*, while retaining deterministic
configured seeds for native comparisons and automation.

Hit rolls consume a draw even for probability zero or one and compare
against the stored f32 `(raw % 1000) * f32(0.001)`, not a 10,000-step
grid. Combat probability sampling now preserves that grid and those
unconditional draws. Native initial-ATB interpolation sorts bounds,
always consumes a draw even when bounds match, and keeps the arithmetic
wider until its final f32 write; `range_f32` now matches this path.
Existing per-caller eligibility/short-circuit audits remain necessary.

Unicorn matches 10,000 raw outputs across five seeds and multiple
twists, another 10,000 ATB interpolation results, extreme-probability
draw counts, lazy seed 4357 and CRT/MT independence. Rust regressions
check full-stream checksums, threshold draw gates, sorted/equal bounds
and native interpolation bits. Validation passes 200 shared tests,
five combat E2E tests, all-targets checking, game build and scoped style
checks; the earlier 22 decoder/corpus tests also passed.

At this generator milestone, MT reseeds at `0x409b6d`, `0x4a7085`
and `0x5890b7` obtain a value through IAT `0x8427e0`; that import's
name/lifecycle still needs confirmation from the unpacked executable.
The current simulation/player/world owners, construction-time CRT
reseeding, script/world domain membership and complete cross-consumer
ordering are not yet original-global behavior. No RNG parity todo
is closed.

### Game-owned CRT sharing, constructor reseeds and script bounds

The owned `pal4_dump_SCY.exe` rebuilds imports: IAT `0x8427e0` is
`winmm.dll!timeGetTime`. Its seed-call bytes match the primary dump
at `0x409b66..0x409b72` and `0x5890a0..0x5890bc`, resolving the
provider used by the independent MT seed paths. MT is not seeded by
the emitter's epoch-second `time(NULL)` provider.

Script signature `int giGetRandnum( int, int )` at `0x8a8df4` is
registered to `0x5d3150` at `0x4610cc`. It consumes CRT `rand`, then
returns `first + rand % (second - first)` with signed division and
32-bit wrapping arithmetic. Positive bounds are **half-open**, not
inclusive; reversed bounds are not sorted. For seed 1, `(2,5)` yields
4, `(5,2)` yields 7 and `(0,41)` yields 0. Native equal bounds divide
by zero after consuming a draw. The runtime deliberately keeps that
invalid-input case nonfatal, returning the first bound after the draw.

One PAL4 asset-loader-lifetime CRT owner now connects script random,
all live combat EFT players/task timing, and supported world particle
runtimes instead of separate script/thread/per-player/per-emitter
sources. Actual particle-instance construction globally reseeds from
epoch seconds, including nested EFT emitters. Standard restart and
pooled world-effect reactivation retain the stream rather than
reconstructing/reseeding it.

On a cold combat EFT request, root preparation (`0x00630353` →
`0x00629810`) samples `CameraStart` before the uninitialized-group
fallback constructs objects (`0x00629870` → `0x0062953a` →
`0x00628e00`). The factory initializes the embedded wrapper and its
child at that object's position in the walk; a cold standard emitter
reseed therefore does not move before the enclosing `CameraStart`.
Both original builds and Yaobow's cold build follow that order.

Explicit agent battle seeds also select a fixed CRT constructor seed,
keeping automated combat/effect runs reproducible. Battle deactivation
clears that constructor override without rewinding the stream.
Standalone pure runtimes retain their explicit/local seeds for tests.
The independent combat MT generator is not merged into this owner.

Bounded-world births now consume the native life, speed, XYZ direction,
position, eight color, four size and optional two angle draws in order.
Zero biases still consume draws. They use the existing native scalar/
ramp helpers, removing the omitted color/size draws and old position-
first order that would otherwise corrupt the newly shared stream.
Their existing narrow property admission is unchanged.

Unicorn verifies 10,000 script results and final CRT states, reversed
bounds, the equal-bound exception's consumed draw, and the original
constructor's time/seed instruction block. Regressions interleave
script draws with two independent EFT players and with world emitters,
check construction versus reset, and match native lifetime bits
`0x40082390` at shared draw 2. Validation passes 211 shared tests,
including owned-world-effect cases, five combat E2E tests, all-targets
checking, the game build and scoped formatting/whitespace checks.

This is not complete process-global parity: remaining CRT consumers
(including other world/script random paths), world-task draw
ordering, complete native construction/cache lifecycles, MT ownership/
`timeGetTime` reseed lifecycles and original mixed-frame acceptance
remain open. No RNG parity todo is closed.

### Player placement and combat music share the CRT stream

The script registrations at `0x46608c` and `0x4661ec` resolve indexed
and current-player random placement to `0x5d52f0` and `0x5d5550`.
Both generate candidate coordinates with three signed CRT draws
(`0x6675e0`) and a fourth distance draw (`0x667630`). Distance bounds
are used in authored order, and equal endpoints still consume the
fourth draw. Native stores the signed samples and the Y/Z displacement
products as f32, but adds the X product to the base before storing.
The runtime now matches this sampling without changing its existing
floor query or retry policy; original collision acceptance is separate.

The combat music scratch VM now delegates `giGetRandnum` to the same
game-owned CRT method as the story VM, including its half-open bounds.
Unicorn matched 10,000 original placement candidate vectors bit for
bit and their final CRT states. The Rust regression checks reversed
and equal bounds and the following script draw. Validation passed
193 targeted unit/corpus tests and five combat E2E tests.

### World Task 19 timers reseed the combat effect CRT stream

The original Task 19 constructor (`0x005a09d8..0x005a0a1a`) passes
`timeGetTime()` converted to f32 as the seed argument to the range helper
`0x00667630`. The helper checks whether that float is positive, truncates
it to a 64-bit integer and seeds from the low 32 bits, then draws once.
Equal endpoints still reseed and draw. A zero tick skips the reseed but
still draws. The range calculation uses the double-precision reciprocal
of 32767 and stores the result once as f32. By contrast, the player
placement callers pass an explicit float zero and never reseed.

Supported machine timers now construct their wait durations through the
same game-owned CRT used by combat effects and scripts. Sampling still
runs at task-group construction for manual and automatic starts; rejected
starts do not touch the stream. Native emulation matched the duration and
the following CRT state for 10,000 cases, including f32 tick rounding,
wraparound and equal endpoints. A regression uses the shipped M11/1
`auto_weather` timer and checks the next script draw. Obstacle launch intervals
at `0x005a4537` and `0x005a4c42` also use this helper (see the obstacle section).
Smithery uses the same CRT stream but reseeds from `time(NULL)` instead
(`0x005905bd..0x005905cb`); see the Smithery discussion above.

### Ambient SOUND object replay reseeds

The sound object (`0x0084a258`) starts with interval zero. Its update
(`0x005a5280`) arms once the voice is inactive and accumulates elapsed time
only within the trigger radius of the controlled actor, measured in 3D.
On reaching the interval (inclusive), it clears elapsed time, draws a new
interval from the shared CRT (`0x005a53c1`), then clears its armed flag and
tries to play if the voice is inactive. The draw precedes the clip lookup;
missing WAV data does not suppress it. The authored `mintime` and `maxtime`
default to 0 and 1 and are passed in authored order. A `0..0` interval
still draws; it does not select looping. The native voice loop count comes
from the common research-count property (`0x005995b6`, with negatives passed
as zero), not the timing bounds. Native execution verified the range and
elapsed equality gates and the retained armed flag. Mixer output and exact
cross-object frame ordering have not been compared against the running game.

### MT probability comparisons do not all round at the same point

Hit, critical, and flee (`0x57cc00`, `0x57cae0`, `0x57cca0`)
store the `(MT % 1000) * f32(0.001)` sample to f32 before comparing.
Block (`0x57cd10`) compares both the sample and `fend_off + f32(0.01)`
without f32 stores. Protection (`0x5389fe..0x538a42`) compares the
unrounded sample strictly below a stored f32 threshold; joint attack
(`0x5578d2..0x5578ff`) uses the unrounded sample with an inclusive
comparison. Combat now selects the appropriate sampling precision
without changing eligibility or consuming extra MT draws.

Native execution with seed 1 confirms that block passes on draw 3 at
fend-off `0.59700006`, protection passes on draw 1 at threshold bits
`0x3f7b645b`, and joint attack rejects on draw 2 at `0x3f49374c`.
Rounding the corresponding sample first flips all three outcomes.

### Unseeded live battles continue the combat MT stream

The MT reseed at `0x5890b7` belongs to the combat-skill constructor
(`0x588f70 -> 0x589020 -> 0x589090`). The accessor `0x588f30` checks
the initialization bit at `0x8f7b64` and caches the result at
`0x8f7b60`. Executing the accessor with registry helpers stubbed
produced one registration and lookup followed by nine cached returns
over ten calls. This constructor is not a per-battle reseed.

Yaobow keeps an MT stream on the PAL4 asset loader and supplies it to
unseeded live battles before initial status and ATB setup. Explicitly
seeded battles and standalone simulations retain independent streams.
This MT is separate from the CRT used by scripts and effects.
Original startup calls window initialization at `0x40b153` (MT seed
`0x409b6d`), then game initialization at `0x40b162`. Game initialization
creates the combat singleton at `0x5b53fd -> 0x574180`; its constructor
reaches `CombatNSkill` through `0x574292 -> 0x5279b0 -> 0x528590`,
replacing the window seed before play starts. Yaobow seeds at PAL4
asset-loader creation rather than first battle, modeling the effective
startup seed rather than the transient window seed. Windows uses the
original `timeGetTime` API; other platforms use the low 32 bits of Unix
wall-clock milliseconds as a fallback.

The other verified MT reseed is in the `HelpWindow` constructor
(`0x4a7010`, seed call `0x4a7085`). The show handler (`0x4a7240`)
requests creation through `0x4a9aa0` only when the manager lacks the
named instance. `0x4be610` calls the registered constructor and stores
the result; closing and reopening a cached window do not seed again.
Native execution of the seed site with a clock value of 42 produced
`2205006796` followed by `3208168527`. Yaobow reseeds the shared MT on
the first Help open per loader, even if a live battle already used it,
without affecting isolated battle seeds. If Help opens before the
first battle, the battle uses the reseeded stream.

### Protection uses the defender's favor and native rounding

In `tryProtect` (`0x538979..0x53898f`), the defender's role index
selects an entry from the defender's own four-element favor array.
The would-be protector's favor is not read. The live battle setup
now takes these self-slot values from persistent player favor, which
the story VM updates via `giAddPlayerFavor`.

The original HP-state check (`0x5845b0..0x584617`) rounds current HP to
f32, divides by integer max HP, and compares the unrounded quotient
with f32 thresholds `0.20` and `0.40`. With max HP `9,999,999`,
`2,000,000` HP is wounded and `4,000,000` HP is normal, despite f32
division rounding those ratios down to the respective thresholds.
The protection threshold (`0x538995..0x5389fe`) rounds the division
and multiplication separately, then adds the configured base and
HP-state bonus before a single final f32 store. There is no clamp.

Native execution with stubbed actor and formula lookups matched five
HP fixtures and 10,000 threshold inputs. Rounding the base addition
early changed 2,201 thresholds in that sample. Selection is unchanged:
protection and joint attack both use raw `MT % count` when the passing
list is nonempty, even if it contains only one entry (`0x562f85`,
`0x5579d3`). The separate interpolation at `0x570c2a` is not either
of these selection paths.

### AI target weights and MT draw boundaries

The target selector (`0x5614a8..0x5616d5`) compares the unrounded
MT sample against the assigned-target weight. If that branch wins but
has no matching target, it returns no target without a second draw.
The weakest branch compares the stored f32 sample with the stored f32
sum of assigned and weakest weights, choosing the lowest current HP.
The random branch adds the random weight without rounding that final
sum and only runs if the stored sample is strictly below it.

Both assigned and ordinary random picks interpolate from zero to the
candidate count and truncate the result without an intermediate f32
store (`0x56159f`, `0x561700`). They are not raw MT modulo picks.
Native probes matched 10,000 picks on both paths and seven branch
fixtures. Seed 1 distinguishes the wide assigned comparison from the
rounded weakest comparison at threshold bits `0x3f7b645b`.

### Grade bonus items use a different upper endpoint

The previously unidentified MT caller at `0x570c2a` picks a
settlement bonus item from a `Property.PRIZE_LEVEL` tier. All 14
grade-bonus pick sites truncate a wide interpolation from zero to
`count - 1`, unlike the AI target picker, which uses `count`. For a
two-item tier the original always selects the first item, and even a
one-item tier still consumes a draw. Executing 10,000 picks across the
14 native sites matched the index calculation, including singleton
tiers. The runtime skips missing tiers rather than indexing an empty
pool.

### Enemy action weights and per-monster rewards

The action selector (`0x55ed89..0x55f5e2`) stores its MT sample to
f32, then compares it inclusively against wide cumulative weights:
cure, special attack, other, normal attack, flee, summon, revive,
and assigned skill. It adds authored weights as-is. Native execution
matched 10,000 branch selections; 2,022 differed from the previous
f32 accumulation and negative-weight clamp in the same probe.
Native action lookup (`0x560270`, `0x560440`) requires the actual AI
type and state row. No match draws nothing; a roll outside all
intervals draws once but selects nothing. The readiness caller does
not synthesize a replacement action and clears ATB regardless of the
return value (`0x57b5b9`, `0x57b685`, `0x5293f0`). This is separate
from the normal-attack fallback explicitly used by selected handlers
such as cure (`0x55f7f3`) and assigned skill (`0x560267`).

The scripted round limit runs before enemy AI. The round-start
callback increments the counter and ticks statuses (`0x52b5e0`);
the enemy wrapper skips readiness if that killed the actor
(`0x530c6f..0x530cc3`). Readiness (`0x57b5e0`) checks the exact
enemy ID and round, then emits the authored battle-end event and
returns before command eligibility, AI RNG, or ATB reset. Bound
enemies can therefore still trigger the scripted outcome. Seven
original instruction-path fixtures verified matching and nonmatching
cases using the native getters and ATB reset with event dispatch stubbed.

The settlement loop (`0x570741..0x57083c`) takes one MT draw for money
even when both endpoints are equal. It sorts the f32 endpoints,
interpolates without rounding, then adds the result to the running
integer total before truncating. Each of the four authored drop slots
with a nonzero item ID draws afterward, in slot order, and awards the
item when the wide sample is less than or equal to the f32 rate.
A zero-rate slot can pass on a zero sample; an empty slot draws
nothing. Tests executed 10,000 original per-monster loops with
double and extended x87 precision, matching money, item IDs, and
MT state. The original state table (`0x52c1a8`) labels eligible states
3 and 4 as Dying and Dead. Fleeing and Fled (5 and 6) are excluded.
Yaobow applies the same filter to both current and archived actors:
a fled monster archived when its slot is reused earns no EXP, money,
drops, or defeated-monster credit and consumes no reward draws.
