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

The functional p7 menu is `yaobow\yaobow\scripts\openpal4\game_menu.p7`.
It reads and mutates the authoritative session through `IPal4MenuState`;
there is no separate script-owned inventory or stat model. Escape opens/closes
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

Earth-pearl property 3067 is a separate native special case despite its
zero menu-use flag. Its `0x004735c0` handler starts an `EarthBall` scripted
continuation rather than function 9121, which is also registered to the no-op.
Return-destination and continuation handling remain unverified/unimplemented;
the item stays disabled rather than teleporting to a guessed entrance.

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
header/padding, Chinese punctuation rules
and explicit accessory-slot selection still require
follow-up. Magic, Forging,
Quest and the on-screen world-map picker remain unimplemented.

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

Exact native header visibility/height, frame/content insets and column
padding remain separate follow-up work. The native Oiram geometry routines
at RVAs `0x00093450`, `0x00093ad0` and `0x00093da0` have been located,
but their runtime header configuration is not yet fully established.
The current scroll page size therefore uses the existing authored list
rectangle; this is not a claim of complete viewport pixel parity.

Further owned-binary tracing establishes that CEGUI's list constructor
at RVA `0x0007443d` defaults `ShowHeader` to true. The property-menu builder
adds empty-label columns with widths 0.5 and 0.4 at
`0x0047091c..0x004709bc`, then assigns `zi0:mingcheng` and `zi0:shuliang`
header artwork at `0x00470a66..0x00470b51`. Oiram's child layout multiplies
the font line spacing by 1.5 for header height (`0x00093c0c`); its frame-size
routine stores four 2-pixel extents (`0x00093da0`).
These findings are not implemented yet: the equipment builder, full
render-area/row-origin formulas and column clipping must be reconciled
before changing layout and scroll limits together.
Both shipped list widgets also set `ItemHeightExtent` to 8. The Oiram
`OLDefaultItem::getPixelSize` routine at RVA `0x00090580` includes the
owner's extra-height field (`+0x7c4`) in addition to font and row-separator
metrics; the whole row height must not be used as font line spacing.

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
confirmation wording follows GameString 231/109 without their rich-text
markup. Full standalone SaveWindow composition, original confirmation
highlighting/FormatEditbox behavior, and property cached-item row ordering
remain separate parity work. In particular, row 0 here means the first
row in the existing inventory representation, not a newly certified
native ordering or cached-item partition.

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
`0x00599990` does. For height selection, `0x004253cf` calls nearest
object dispatcher `0x005a6610` with the leader position and tolerance returned
by `0x00443790` (twice the player object's float at offset 0xdc). Height-limited
objects require strict bounds around the player's Y; height-limit zero bypasses
that check. Native `0x00666cf0`/`0x00666f10` derive that float by merging the
actor DFF's atomic bounding spheres in clump-local coordinates, cancelling the
root world transform. DFF loading at `0x006b6ed7` prepends atomics; traversal at
`0x006b6020` therefore reverses serialized order. This matters because sphere
merging is order-dependent. The actor loader now computes and caches the same
diameter during its existing parse, rather than guessing a height constant.
Invalid sphere data is ignored and coincident centers avoid division by zero.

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
- Action-task update `0x005927a8` observes animation completion, decrements
  its action count, and holds the final pose when the count reaches zero.
  The selected keys use action `B`, count 1.
- Task readiness at `0x005ebed4` waits for predecessor state 4 and compares
  elapsed time minus predecessor finish time with the authored wait.
  This dependency-relative comparison is strict (`>`), not `>=`.
  The selected keys delay task 17 by 0.3 seconds after the handle animation.
- `0x00598adf` activates the named target through vtable slot `0x50`,
  passing the source object's position. Offset `0x50` in the task latches
  that activation. `0x00598af7` implements the optional completion wait;
  the target's `0x005a1650` getter tests both machine task groups.

The selector requires manual, non-repeating, non-stored, single-use machines,
empty research callbacks, no inventory/leader/marker/collision/disappearance
requirements, wait mode 1, zero expected durations, a non-waiting script,
one-shot action and a finite nonnegative link delay. Before consuming the
key, startup verifies the scene script function, playable animation and a
fully supported movement target. Missing or unsupported links cannot
partially execute a key program.

Hidden/disabled/exhausted keys are ineligible. Physical input applies the
existing nearest-object distance and height checks; named interaction
bypasses distance but preserves height eligibility. Delay/cursor progression
uses the simulation gate; armatures retain the existing engine animation
clock. Reset cancels a pending link without recharging the consumed key or
rewinding an already-activated door. Scene replacement discards pending
non-stored key programs. Native store flags still govern door persistence:
the M07/2 `door02` and `door03` motions are non-stored and reset on reload.

This does not implement stored switch cursors, inventory-conditioned
activators, task 15 controllers, arbitrary compound/parallel script tasks,
platforms/riding, or script-driven `giGOMTouch` activation of keys. Direct
`giGOMTouch` and the supported task 17 links currently activate movement
programs; key scripts enter through the idle player/agent interaction path.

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
  Its final service calls refresh `palColorMiniMapManager` and
  `palFloorAttributeProcessor`; they are not camera-follow calls.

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
Live camera-follow telemetry was not validated: PAL4 currently leaves the
agent camera fields at their default zero values.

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
116 tasks wait for their script group; 11 launch without waiting. The
three start-relative waits have no predecessor and the same zero-delay
readiness as the finish-relative singleton tasks. Registration still requires
actual rigid-mesh geometry and a resolvable scene script function. Tilted
script surfaces use the complete authored mesh transform; eligible tilted
manual linear programs are covered by the extension below. Registration runs
during scene finalization, after the script module is available, rather than
during the earlier GOB stage.

Native dispatcher `0x0059f957` creates task 2 and configures it through
`0x00598040`. Startup `0x00597df0` registers a separate script context
under `palGameOMTask_script`, with a function-qualified name to suppress
duplicate active entries (`0x007dc8f0`). Nonwaiting tasks complete at
startup; waited tasks poll group status through `0x00597ff0` /
`0x007dd320`. Boarding is an edge, not a continuous proximity trigger:
`0x0059cf10` starts touch-type-0 programs only on first contact, and
leaving (`0x0059cf80`) only clears boarding. Script contexts are independent
of the task object's running flag: resetting/disabled polling does not
silently destroy an already launched script. Scene replacement does clear
the outgoing task contexts.

The AngelScript host now retains separate operand stacks, registers,
string-result registers, caller stacks, immediate-mode flags and suspended
continuations for each task script, sharing the existing engine services,
globals and string-handle heap. Story scripts are not overwritten or
used as a serial queue for boarding callbacks. New interaction dispatch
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
checks all 127 functions, waited/nonwaited counts and both recovered callback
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
matrix and measures its Euclidean distance from the camera. World initialization
at `0x005b5417` supplies a 1200-unit cutoff. Geometry below it is suppressed;
the next 50 units ramp alpha from zero to 255 with native 8-bit rounding.
At full opacity the normal render callback is restored. Entity visibility,
actual-mesh collision, leader selection and movement remain independent.
The separate mode-dependent 1800-unit cutoff is not implemented by this slice;
absent-property defaults and clipped empty/script-only surfaces are unchanged.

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

Saved-camera inspection of G7's original `2\C.dff` sphere center shows no
platform at distance 1180, partial transparency at 1225 and full geometry at
1270, while sibling platforms remain opaque. This uses owned save fixtures;
PAL4 does not implement the PAL5-only camera-control endpoints. No runtime/VM
errors occur. Owned validation processes and slots96/97 are cleaned up without
writing user saves1-5 or changing the pre-existing dirty asset submodule.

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

The broader pure-link controllers are not safe to enable just because task17
is understood: M14/1 `autoLava` and M14/3 `antoLava` target unfinished obstacle
programs with randomized task19 waits, movement effects and task6; M17/1 and
M17/3 `ctrlr` target obstacle launch/effect programs with task22 self-rotation
and rollback. Their complete dependencies, hazards and lifecycle remain gated.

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
changes the global input mode and disables camera distance optimization.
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
Unsupported formats, poles, rolled views and unknown targets retain the
existing legacy fallback; that fallback is not claimed as native parity.
Zero/invalid simulation deltas cannot advance a camera run, and completion
clamps at the authored duration. No extra input lock is introduced here.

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
argument. The shared follow-mask side effect is now honored for valid modes
0-5; preset transforms and the remaining mode-specific behavior are not
implemented. Omitting this side effect after implementing autoseek would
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
Selecting a preset does not cancel an in-flight camera-data task.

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
The fixed-pivot keyboard section below adds bounded yaw controls.
Native temporary mouse peeking, collision/distance optimization and
the additional mode0/5 environmental adjustment (`0x00423be0`) remain
unimplemented; this is unobstructed preset geometry, not complete camera
controller parity.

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
  mode and distance-optimization flag, then selects mode0 and disables
  optimization. Update `0x00593350` waits for camera completion and restores
  those saved values. Its optional autoseek reselects the current preset
  (`0x005eab30`) and seeks the player (`0x005e9e70`); it does **not** call the
  per-player follow-mask setter.

Admission is deliberately narrower than the native dispatcher: a manual,
nonrepeating, nonstored, unlimited, unconditional singleton task11 with
wait-mode1, zero delay/expiry and no floating/collision/activation companions.
The referenced CAM file must contain exactly one supported noninstant
coordinate-mode1 orbit, and its starting target must be known and unrolled.
Missing/unsupported assets fail before consuming an activation or acquiring
input ownership; script-prepared CAM data is never overwritten.

The task starts on the first positive simulation tick and interpolates on
subsequent ticks. A weak, transient session input lease blocks manual movement,
camera adjustments, gameplay menus, save/load hotkeys and new interactions,
without changing durable script locks or the follow mask. Completion reselects
the current preset (native default0 if none has been selected), discards
previous manual orbit adjustments as the native selector does, seeks the
leader and releases the lease. Unlimited controllers can then be activated
again. Agent `script_running` includes pending/running object-camera tasks.

Reset, activation changes, disable/unload, explicit seek/transform restoration,
scene replacement and replacement camera runs cancel ownership without a
completion autoseek. Cleanup cannot clear a replacement owner's input lease.
Camera wait continuations capture their run generation instead of waiting on
an unrelated replacement run. Cancellation uses scoped cleanup rather than
leaving the native global mode0 latched after a task is destroyed.

Fourteen camera-related shared tests and the PAL4 fileformat camera regression
pass, including original admission/nearest selection, busy/reset ownership,
empty/multiple/unsupported CAM rejection and M14 compound rejection.
PAL4-only all-target checks, formatting and release build pass using the
existing prebuilt native dependencies.

Final-release live checks pass all four original M08 programs with20
independently computed trajectory samples each, exact endpoints, pause,
manual movement/camera/menu suppression, preset autoseek, unchanged durable
lock/follow flags, unlimited retrigger, interrupted/nonstored reload and
working camera input after scene cancellation. The original M15/2
`trans19`/`func7007` four-shot callback, waits, pause, active-shot replacement
and PNG capture still pass. User-save hashes remain unchanged; owned slots
and game processes are cleaned up.

This still uses the renderer's unobstructed camera model: native
collision/distance optimization and mode0/5 environmental adjustment remain
incomplete; bounded fixed-pivot keyboard controls are added below. Multi-record/instant CAM
families, simultaneous object-camera owners, finite/stored/conditional
controllers and M14 mixed task11-14 programs remain gated.

## Fixed-pivot keyboard camera orbit

The existing Q/E bindings can now turn a known, unrolled fixed camera without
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
- Mouse input at`0x004246aa` through`0x004248e0` is separate temporary
  peeking: it captures base yaw/pitch, clamps accumulated changes to
  approximately60/20 degrees, then restores the captured angles on release.
  Some restoration branches also seek the player. It is not equivalent to
  enabling the current persistent RMB-drag implementation in a fixed view.

Q/E fixed-pivot input uses the verified200-degree/second action rate and
positive-action precedence. Existing following-camera keyboard, gamepad,
mouse and wheel bindings are unchanged, including their previous speed.
Fixed-pivot gamepad/mouse/wheel behavior remains gated pending its own native
contract.

The session now owns the explicit current camera target as well as orbit
settings. Following-camera placement, presets, seeks and every script-camera
update publish the point actually used to compose the view. Fixed yaw rotates
the actual eye around that point, preserving current height and radius rather
than applying stale gameplay offsets. It updates the shared orbit so a later
follow/seek can retain those angles and distance. No manual height clamp is
applied just because a low-angle authored view is being turned.

Save snapshots restore the target with the exact camera matrix; controller
replacement keeps the same session state. Ordinary scene replacement clears
the old target. This replaces the VM's separate transient pose cache, so
script and party cameras no longer have different target ownership. Unknown,
nonfacing, rolled and degenerate views do not acquire a guessed pivot.
Durable script locks, menus/dialogs and task11 input ownership suppress fixed
yaw without changing their locks or follow flags.

Two focused regressions cover nonleader pivots, actual geometry versus stale
orbit settings, both yaw directions, JSON/runtime-snapshot restoration,
controller replacement, invalid/rolled/unknown views and input ownership.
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
  greater than the authored value (`0x005ebed4`). Existing mode1 scheduling
  is unchanged.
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

The YPR/YPRD control syscalls remain unsupported. The complete M14 transport
controller subset is implemented below; other mixed groups remain gated.
The native distance trace also distinguishes the separate
1200/1800 clipping-distance selector (`0x005cc2f0`) from the six camera
presets: `0x005eab30` does not select that cutoff. That selector and camera
obstruction/environmental correction remain unfinished.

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
for original `func7001`. Their sources are nonstored, manual, nonrepeating
and single-use per scene visit; the nine sphere targets are stored.

`item_activation.rs` supplies this bounded program's strict clocks, atomic
item checks, native item feedback and consumption, physical/named/scripted
dispatch, cancellation without count refunds and independent waited task
context. Task15 completes during startup; task2 starts its script on its
first update and waits for that module/function's task root, not unrelated
scripts. Generic AngelScript continuations are not serializable: saves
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
are unchanged. Both standard particle emitters, finite nonstored effect
playback/retirement and complete M07 controller acceptance remain pending;
this geometry/material prerequisite does not register H_077 or admit M07.
