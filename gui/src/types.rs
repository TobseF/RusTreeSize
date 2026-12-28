//! File types: space per extension or per group of extensions, their colors, and the panel that lists them.

use crate::data::{human, thousands};
use crate::data::Node;
use crate::palette;
use crate::typeindex::{Stat, TypeIndex};
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, Vec2};
use rustreesize::{tr, trf};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

/// What the colors of the tiles stand for
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ColorBy {
    Folder,
    /// file extension
    Type,
    /// see [`GROUPS`]
    Group,
}

impl ColorBy {
    /// Name in the settings file
    pub fn id(self) -> &'static str {
        match self {
            ColorBy::Folder => "folder",
            ColorBy::Type => "type",
            ColorBy::Group => "group",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "type" => ColorBy::Type,
            "group" => ColorBy::Group,
            _ => ColorBy::Folder,
        }
    }
}

struct Group {
    de: &'static str,
    en: &'static str,
    /// extensions in lower case, separated by whitespace
    exts: &'static str,
}

/// Every extension belongs to one group only; the most common meaning decides.
static GROUPS: &[Group] = &[
    Group {
        de: "Videos",
        en: "Videos",
        exts: "mp4 mkv avi mov wmv webm m4v mpg mpeg m2ts mts vob flv f4v 3gp 3g2 ogv rm rmvb divx asf mxf bik bk2 usm insv braw \
               r3d prproj veg",
    },
    Group {
        de: "Bilder",
        en: "Images",
        exts: "jpg jpeg jpe jfif png gif bmp tif tiff webp heic heif avif jxl jp2 svg ico icns cur tga dds exr hdr pcx ktx ktx2 \
               cr2 cr3 crw nef nrw arw sr2 dng orf rw2 raf pef srw x3f raw psd psb xcf kra ai eps afphoto afdesign cdr indd lrprev \
               lrdata insp",
    },
    Group {
        de: "Audio",
        en: "Audio",
        exts: "mp3 flac wav wave aac m4a m4b m4p ogg oga opus wma aif aiff alac ape wv dsf dff mid midi amr ac3 dts mka aa aax caf \
               sf2 sfz nki ncw wem bnk fsb flp als cpr ptx",
    },
    Group {
        de: "Dokumente",
        en: "Documents",
        exts: "pdf doc docx docm dot dotx odt ott rtf txt md tex xls xlsx xlsm xlsb ods csv tsv ppt pptx pptm pps ppsx odp odg vsd \
               vsdx one pub epub mobi azw azw3 fb2 djvu xps oxps pages numbers key eml msg pst ost mbox chm hlp",
    },
    Group {
        de: "Archive",
        en: "Archives",
        exts: "zip zipx 7z rar tar gz tgz bz2 tbz tbz2 tz2 xz txz tz zst tzst lz lz4 lzma lzh lha br z arj ace sit sitx cpio cab wim \
               esd swm nupkg whl crate gem pack 001 002 003 004 005",
    },
    Group {
        de: "Backups",
        en: "Backups",
        exts: "bak bkp bkf backup old orig sav wbk gho ghs tib tibx mrimg mrbak vbk vib vbm vrb v2i adi pbd afi spf spi abk bkup \
               trsnp sbf dbk nbd nbf qic",
    },
    Group {
        de: "Datenträgerabbilder",
        en: "Disk images",
        exts: "iso img vhd vhdx avhd avhdx vmdk vdi qcow qcow2 qed hdd vmem vmsn vmss nvram ova ovf dmg toast nrg mdf mds ccd \
               cso chd wbfs rvz nsp xci",
    },
    Group {
        de: "KI-Modelle",
        en: "AI models",
        exts: "gguf ggml safetensors ckpt pt pth onnx onnx_data onmlc tflite mlmodel mlpackage pb h5 hdf5 keras caffemodel \
               engine trt llamafile lora npz npy pkl joblib params mnn rknn",
    },
    Group {
        de: "Programme",
        en: "Programs",
        exts: "exe dll msi msp msu msix msixbundle appx appxbundle com scr ocx cpl drv so dylib app deb rpm appimage snap flatpak apk \
               aab xapk ipa jar war ear pyd node asar vsix xpi crx efi mui winmd wasm",
    },
    Group {
        de: "Quellcode & Web",
        en: "Source code & web",
        exts: "c cc cpp cxx h hh hpp hxx inl rs go py pyi pyx ipynb java kt kts scala groovy gradle js mjs cjs jsx ts tsx cts vue \
               svelte css scss sass less html htm xhtml php rb pl pm lua swift m mm cs vb fs fsx dart r jl ex exs erl hs clj elm zig \
               nim asm s sh bash zsh fish bat cmd ps1 psm1 psd1 vbs json json5 jsonl yaml yml toml xml xsd xsl xslt ini cfg conf \
               properties proto cmake mk patch diff glsl hlsl wgsl",
    },
    Group {
        de: "Build-Dateien",
        en: "Build output",
        exts: "o obj lib a pdb ilk exp idb ipdb iobj rlib rmeta rcgu d dep pch gch ipch tlog lastbuildstate pyc pyo class dex oat \
               odex vdex map tsbuildinfo nib res resources hi beam elc dwo dsym",
    },
    Group {
        de: "Datenbanken",
        en: "Databases",
        exts: "db db3 sqlite sqlite3 db-wal db-shm sqlite-wal sqlite-shm sqlitedb mdb accdb ldb sst ldf ndf frm ibd myd myi \
               dbf sdf edb jfm sdb nsf fdb gdb kdbx lrcat lrcat-data sql parquet feather arrow orc avro duckdb",
    },
    Group {
        de: "Spieldaten",
        en: "Game data",
        exts: "pak ucas utoc uasset uexp ubulk umap vpk wad bsp gcf ress assets unity3d unitypackage bundle assetbundle bsa ba2 esm \
               esp rpf forge big mpq casc archive evepack rpkg pck bdt bhd rstexbin upk xnb mca",
    },
    Group {
        de: "3D & CAD",
        en: "3D & CAD",
        exts: "stl 3mf step stp iges igs fbx blend blend1 gltf glb dae ply 3ds max ma mb c4d usd usda usdc usdz abc vdb dwg dxf dwf \
               skp f3d f3z ipt iam sldprt sldasm catpart catproduct ifc rvt rfa gcode bgcode scad fcstd brep x_t x_b las laz",
    },
    Group {
        de: "Temporäre Dateien & Logs",
        en: "Temporary files & logs",
        exts: "tmp temp cache part partial crdownload download opdownload swp swo log log1 log2 etl evtx trace dmp mdmp hdmp core \
               stackdump wer blf regtrans-ms chk pf ds_store",
    },
    Group {
        de: "System & Schriften",
        en: "System & fonts",
        exts: "sys cat inf pnf manifest mum lnk url hiv hve reg nls ttf otf ttc woff woff2 fon fnt eot theme msstyles deskthemepack \
               admx adml mof mun ko",
    },
];

/// Index in [`GROUPS`], `None` for unknown types
fn group_of(ext: &str) -> Option<usize> {
    static MAP: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    MAP.get_or_init(|| GROUPS.iter().enumerate().flat_map(|(i, g)| g.exts.split_whitespace().map(move |e| (e, i))).collect())
        .get(ext)
        .copied()
}

/// Search text that finds the files of a type
#[derive(Clone, Debug, PartialEq)]
pub struct Search {
    pub text: String,
    pub regex: bool,
}

impl Search {
    fn new(exts: &[&str]) -> Self {
        match exts {
            [""] => Search { text: r"^\.?[^.]*$".into(), regex: true },
            [e] if !e.contains(['*', '?']) => Search { text: format!("*.{e}"), regex: false },
            _ => {
                let all: Vec<_> = exts.iter().map(|e| regex::escape(e)).collect();
                Search { text: format!(r"\.({})$", all.join("|")), regex: true }
            }
        }
    }
}

/// One line of the panel
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub label: String,
    pub files: u64,
    pub alloc: u64,
    pub color: Color32,
    /// `None` for the collection of all unknown types
    pub search: Option<Search>,
}

/// The types of a folder, largest first, and the colors for its files
#[derive(Default)]
pub struct Legend {
    pub entries: Vec<Entry>,
    index: Rc<TypeIndex>,
    /// extension -> entry
    entry: Vec<Option<u32>>,
    sums: RefCell<Sums>,
}

/// Space per entry; kept, because there can be thousands of entries, but most tiles have only a few of them
#[derive(Default)]
struct Sums {
    alloc: Vec<u64>,
    used: Vec<u32>,
}

impl Legend {
    /// The colors are handed out by total size. Files without a known type do not use one up.
    pub fn new(index: &Rc<TypeIndex>, folder: i64, by: ColorBy) -> Self {
        let stats = index.stats(folder);
        // (label, known, members)
        let mut sets: Vec<(String, bool, Vec<&Stat>)> = Vec::new();
        if by == ColorBy::Group {
            let mut members: Vec<Vec<&Stat>> = vec![Vec::new(); GROUPS.len() + 1];
            for s in &stats {
                members[group_of(index.ext(s.ext)).unwrap_or(GROUPS.len())].push(s);
            }
            for (i, m) in members.into_iter().enumerate().filter(|(_, m)| !m.is_empty()) {
                let label = GROUPS.get(i).map_or(tr!("Sonstige", "Other"), |g| tr!(g.de, g.en));
                sets.push((label.into(), i < GROUPS.len(), m));
            }
        } else {
            for s in &stats {
                let ext = index.ext(s.ext);
                let label = if ext.is_empty() { tr!("ohne Endung", "no extension").into() } else { format!(".{ext}") };
                sets.push((label, !ext.is_empty(), vec![s]));
            }
        }
        let size = |m: &[&Stat]| m.iter().map(|s| s.alloc).sum::<u64>();
        sets.sort_by_key(|(_, _, m)| std::cmp::Reverse(size(m)));
        let mut entries = Vec::new();
        let mut entry = vec![None; index.exts()];
        let mut rank = 0;
        for (label, known, members) in sets {
            let color = if known { palette::type_color(rank) } else { palette::other_type() };
            rank += usize::from(known);
            for s in &members {
                entry[s.ext as usize] = Some(entries.len() as u32);
            }
            let search = (known || by != ColorBy::Group).then(|| Search::new(&members.iter().map(|s| index.ext(s.ext)).collect::<Vec<_>>()));
            entries.push(Entry { label, files: members.iter().map(|s| s.files).sum(), alloc: size(&members), color, search });
        }
        let sums = RefCell::new(Sums { alloc: vec![0; entries.len()], used: Vec::new() });
        Legend { entries, index: index.clone(), entry, sums }
    }

    pub fn color(&self, file_name: &str) -> Color32 {
        let entry = self.index.ext_of(file_name).and_then(|e| self.entry[e as usize]);
        entry.map_or_else(palette::other_type, |i| self.entries[i as usize].color)
    }

    /// Calls `f(entry, space)` for a file or everything below a folder
    fn visit(&self, n: &Node, mut f: impl FnMut(u32, u64)) {
        if n.is_dir {
            self.index.below(n.id, |e, _, alloc| self.entry[e as usize].into_iter().for_each(|i| f(i, alloc)));
        } else if let Some(i) = self.index.ext_of(&n.name).and_then(|e| self.entry[e as usize]) {
            f(i, n.alloc);
        }
    }

    /// Space per entry (index in `entries`), largest first: of `nodes`,
    /// or with `whole` of everything below that folder except `nodes`.
    pub fn mix<'n>(&self, whole: Option<i64>, nodes: impl Iterator<Item = &'n Node>) -> Vec<(u32, u64)> {
        let sums = &mut *self.sums.borrow_mut();
        let mut add = |i: u32, alloc: u64| {
            let s = &mut sums.alloc[i as usize];
            if *s == 0 && alloc > 0 {
                sums.used.push(i);
            }
            *s += alloc;
        };
        match whole {
            None => nodes.for_each(|n| self.visit(n, &mut add)),
            Some(folder) => {
                self.index.below(folder, |e, _, alloc| self.entry[e as usize].into_iter().for_each(|i| add(i, alloc)));
                for n in nodes {
                    self.visit(n, |i, alloc| sums.alloc[i as usize] = sums.alloc[i as usize].saturating_sub(alloc));
                }
            }
        }
        let mut out: Vec<_> = sums.used.drain(..).map(|i| (i, std::mem::take(&mut sums.alloc[i as usize]))).collect();
        out.retain(|x| x.1 > 0);
        out.sort_unstable_by_key(|&(i, alloc)| (std::cmp::Reverse(alloc), i));
        out
    }
}

// ---------- Panel ----------

/// Height of the title line, which is all that stays of the docked panel
const TITLE: f32 = 26.0;
/// pushed below this height, the panel docks at the bottom
const MIN_BODY: f32 = 60.0;
/// the list above always keeps this much
const MIN_ABOVE: f32 = 120.0;

pub struct Split {
    pub above: Rect,
    /// `None` while docked
    pub body: Option<Rect>,
    /// the user has finished changing the size
    pub changed: bool,
}

/// Divides `full` and draws the title line in between: drag it to resize or dock, click it to dock or open.
pub fn split(ui: &mut egui::Ui, full: Rect, title: &str, open: &mut bool, height: &mut f32) -> Split {
    let max = (full.height() - TITLE - MIN_ABOVE).max(MIN_BODY);
    let shown = |open: bool, height: f32| if open { height.clamp(MIN_BODY, max) } else { 0.0 };
    let bar = |body: f32| Rect::from_min_max(egui::pos2(full.min.x, full.max.y - body - TITLE), egui::pos2(full.max.x, full.max.y - body));

    let id = ui.id().with("types_title");
    let resp = ui.interact(bar(shown(*open, *height)), id, Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title));
    let mut changed = false;
    if resp.clicked() {
        *open = !*open;
        changed = true;
    }
    // (distance between pointer and upper edge, height to come back to after docking)
    // the press, because a drag only starts after the pointer has already moved a bit
    if let Some(p) = ui.input(|i| i.pointer.press_origin()).filter(|_| resp.drag_started()) {
        ui.data_mut(|d| d.insert_temp(id, (p.y - resp.rect.min.y, *height)));
    }
    if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
        let (grab, before) = ui.data(|d| d.get_temp(id)).unwrap_or((0.0, *height));
        let body = full.max.y - (p.y - grab) - TITLE;
        *open = body >= MIN_BODY;
        *height = if *open { body.min(max) } else { before };
    }
    changed |= resp.drag_stopped();

    let body = shown(*open, *height);
    let r = bar(body);
    let t = palette::theme();
    let active = resp.hovered() || resp.dragged();
    if active {
        ui.painter().rect_filled(r, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let line = if active { Stroke::new(2.0, t.accent) } else { ui.visuals().widgets.noninteractive.bg_stroke };
    ui.painter().hline(r.x_range(), r.min.y, line);
    let text = format!("{} {title}", if *open { "⏷" } else { "⏶" });
    ui.painter().text(egui::pos2(r.min.x + 4.0, r.center().y), Align2::LEFT_CENTER, text, FontId::proportional(14.0), t.text);
    resp.on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(tr!("Ziehen: Größe ändern, ganz nach unten: andocken · Klick: ein-/ausklappen", "Drag: resize, all the way down: dock · click: collapse/expand"));

    Split {
        above: Rect::from_min_max(full.min, egui::pos2(full.max.x, r.min.y - 4.0)),
        body: (body > 0.0).then(|| Rect::from_min_max(egui::pos2(full.min.x, r.max.y), full.max)),
        changed,
    }
}

/// Content of the panel. `dots`: show the colors, because the chart uses them.
/// Returns what to search for after a click.
pub fn list(ui: &mut egui::Ui, entries: &[Entry], dots: bool) -> Option<Search> {
    let mut clicked = None;
    let h = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical().id_salt("types_list").auto_shrink([false, false]).show_rows(ui, h, entries.len(), |ui, range| {
        for e in &entries[range] {
            if row(ui, e, dots, h) {
                clicked = e.search.clone();
            }
        }
    });
    clicked
}

fn row(ui: &mut egui::Ui, e: &Entry, dots: bool, h: f32) -> bool {
    let sense = if e.search.is_some() { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), sense);
    if e.search.is_some() && resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(4.0, 0.0))).layout(layout));
    ui.style_mut().interaction.selectable_labels = false;
    ui.allocate_ui_with_layout(Vec2::new(64.0, h), layout, |ui| {
        ui.set_min_width(64.0);
        ui.label(human(e.alloc));
    });
    ui.weak(trf!("{} Dateien", "{} files", thousands(e.files)));
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        if dots {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            ui.painter().rect_filled(dot, 3.0, e.color);
        }
        ui.add(egui::Label::new(&e.label).truncate());
    });
    let clicked = resp.clicked();
    if e.search.is_some() {
        resp.on_hover_text(tr!("Klick: diese Dateien suchen", "Click: search for these files"));
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_extension_is_in_one_group() {
        let mut seen = HashMap::new();
        for g in GROUPS {
            for e in g.exts.split_whitespace() {
                // the same rules as for the extensions in the database
                assert_eq!(rustreesize::db::ext_of(&format!("x.{e}")).as_deref(), Some(e));
                assert!(!e.contains('/'), "{e}");
                if let Some(other) = seen.insert(e, g.en) {
                    panic!("{e} is in {other} and {}", g.en);
                }
            }
        }
    }

    #[test]
    fn colors_follow_the_total_size() {
        let index = crate::typeindex::flat(&[("", 100), ("zip", 50), ("mp4", 40), ("mkv", 30), ("xyz", 20)]);
        let labels = |l: &Legend| l.entries.iter().map(|e| (e.label.clone(), e.alloc)).collect::<Vec<_>>();

        let l = Legend::new(&index, 0, ColorBy::Type);
        assert_eq!(l.entries.len(), 5);
        assert_eq!(l.color("noext"), palette::other_type());
        assert_eq!(l.color("a.ZIP"), palette::type_color(0), "the first known type");
        assert_eq!(l.color("a.mp4"), palette::type_color(1));

        let l = Legend::new(&index, 0, ColorBy::Group);
        assert_eq!(labels(&l)[1..], [(tr!("Videos", "Videos").into(), 70), (tr!("Archive", "Archives").into(), 50)]);
        assert_eq!(labels(&l)[0].1, 120, "unknown types and files without extension");
        assert_eq!(l.color("a.mp4"), palette::type_color(0), "together larger than the archive");
        assert_eq!(l.color("a.mkv"), palette::type_color(0));
        assert_eq!(l.color("a.zip"), palette::type_color(1));
        assert_eq!(l.color("a.xyz"), palette::other_type());
    }
}
