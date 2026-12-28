# Notes for AI agents

## UI tests

`gui/src/uitest.rs` runs parts of the GUI without a window, with synthetic data, and renders them to PNG
(`egui_kittest`, software renderer, no GPU). Prefer this over desktop automation to try out a function or to
see what a change looks like: it is fast, repeatable, and never touches real drives or files.

**Status: a local development aid.** The UI still changes a lot, so for now:
- Do not add these tests to the CI (`.github/workflows/`).
- Do not commit the images; `gui/tests/snapshots/` is in `.gitignore`.

### Before/after comparison

The reference images are local, so a fresh clone has none and every image test fails with `Missing snapshot`.
Create them **before** changing the code:

```sh
UPDATE_SNAPSHOTS=1 cargo test -p rustreesize-gui   # 1. store the current look
# 2. change the code
cargo test -p rustreesize-gui                      # 3. compare
cargo test -p rustreesize-gui dialog_              #    or only the tests whose name contains "dialog_"
```

PowerShell: `$env:UPDATE_SNAPSHOTS=1; cargo test -p rustreesize-gui; Remove-Item Env:UPDATE_SNAPSHOTS`

For each image `gui/tests/snapshots/<name>.png` a run writes:

| File | Content |
|---|---|
| `<name>.new.png` | current look; open this one to see the result |
| `<name>.diff.png` | changed pixels, only on a mismatch |
| `<name>.old.png` | previous reference, only after an update that changed it |

- A failed image test is expected after an intended visual change. Look at `.new.png` and `.diff.png`, then
  accept it with `UPDATE_SNAPSHOTS=1`. Never update just to make a test pass.
- With `UPDATE_SNAPSHOTS=1` image checks always pass, so that run says nothing about the look.
- A test stops at its first failed image, so the assertions after it have not run.

### What is covered

| Tests | Scene | Images |
|---|---|---|
| `tiles_*`, `sunburst_*` | charts of a small synthetic drive, zooming by click, tiles without names and colored by file type | `tiles/`, `sunburst/` |
| `types_*`, `tile_options` | file types from the database, their panel (resize, dock), the line above the tiles | `types/` |
| `exclude_*` | hiding entries: all views, totals, types and search have to agree; context menu and bar | `exclude/` |
| `hardlink_is_shown_once` | treemap layout only, no rendering | – |
| `all_symbols_are_in_the_fonts` | characters in `gui/src` that egui would show as an empty box | – |
| `dialog_*` | "New snapshot": drives, sorting, single folder, browse, drop, options, scan method (Windows), busy, no drives | `newsnap/` |
| `search_options` | the filter line of the search | `search/` |
| `side_list_*` | a row of the right side panel: hover, cursor, click | `sidelist/` |
| `settings_*` | the settings dialog; switching the disk cache | `settings/` |
| `search::tests::*` | searching with the names in RAM and in the database, unpacked and compressed, which have to agree | – |

Not covered: explorer, search results, delete list, context menus, opening a snapshot file, and `App` as a whole.
`App::new` reads the real settings and snapshots, and deleting really moves files to the recycle bin.
**Do not run `App` in a test** before those calls can be replaced like in `host.rs`.

### Adding a scene

- **Data:** build a `Tree` (`dir`, `file`, `add` for attributes and hardlinks) or extend `sample()`. It goes
  through the real database code. Extending `sample()` changes all chart images.
- **Charts:** `Scene::new(Chart::Tiles, "hazelnut", &tree)`, then `click_tile("Users")` and `check("tiles/<name>")`.
- **Dialog:** `DialogScene::new(FakeHost { free: 2 * GB, ..Default::default() })`, then `click("Options")`,
  `enter_folder(..)` and `check(&mut s.h, "newsnap/<name>")`. Use `DialogScene::with` for theme, language and busy.
- **System access:** drives, free space, administrator rights, date and native dialogs go through the `Host` trait (`gui/src/host.rs`).
  Code under test must not call the system directly, or the result depends on the machine.
- Prefer assertions for behaviour and use images for the look only.

### Pitfalls

- Widgets are found by their accessible name. Hand-painted ones need `resp.widget_info(..)`; the charts have none
  and are clicked by position.
- Use `simulate_click()` (real mouse events). `click()` only triggers the accessibility action: it does not set the
  text cursor and also reaches covered widgets.
- Theme and language are process-wide. The scenes hold a lock for that (`set_look`), so never create two at once in
  one test: it would wait forever.
- A tooltip can cover its widget in its first frame and take the click: call `hover()` and `run()` before `simulate_click()`.
- A spinner repaints forever, so `run()` panics; use `run_steps(n)`.
- Native file dialogs cannot be rendered, only their result can be faked.
- The app renders with OpenGL (`glow`), the tests with `wgpu`: driver and OpenGL problems do not show up here.
- `egui_kittest` has to have the same version as `egui`/`eframe`.

### Linux (optional)

The tests also pass in a `rust:1.94-bookworm` container with the package `mesa-vulkan-drivers`. Windows and Linux
differ by up to 2/255 per color; `THRESHOLD` in `uitest.rs` allows for that, so both can use the same images.
