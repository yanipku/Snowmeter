use crate::group::Groups;
use crate::{blur, calc, clock, cpu, fonts, formula, ini, memory};
use crate::log::{section_log, Level};
use crate::measure::{Measure, Ranged, Switch};
use crate::meter::{self, Layout, Meter};
use crate::mouse::{MouseActions, MouseEvent};
use crate::parse::{four_int, whole_number};
use gtk4::cairo;
use gtk4::gdk::prelude::GdkCairoContextExt;
use gtk4::gdk_pixbuf::Pixbuf;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};
// What [Rainmeter] paints behind the meters (BackgroundMode; None = mode 1, nothing)
pub enum Background {
    Image(Pixbuf),              // 0: the Background= image; the window takes its size
    Solid(meter::Fill),         // 2: SolidColor, SolidColr2, GradientAngle
    Scaled(Pixbuf, [i32; 4]),   // 3: Background= cut at BackgroundMargins into 9 pieces
    Tiled(Pixbuf),              // 4: Background= repeated over the window
}

impl Background {
    pub fn draw(&self, cr: &cairo::Context, w: f64, h: f64) {
        match self {
            Background::Solid(fill) => fill.paint(cr, 0.0, 0.0, w, h),
            Background::Image(p) => {
                // Stretch to the window, wich is only another size with SkinWidth/SkinHeight
                let _ = cr.save();
                cr.scale(w / p.width() as f64, h / p.height() as f64);
                cr.set_source_pixbuf(p, 0.0, 0.0);
                let _ = cr.paint();
                let _ = cr.restore();
            }
            Background::Scaled(p, m) => {
                /* corners keep their size, edge stretch one way, the center both ways
                   (Skin.cpp Redraw, BGMODE_SCALED_IMAGE). Cut line: 0, left, size-right, size */
                let [l, t, r, b,] = *m;
                let cuts = |size: i32, a: i32, z: i32| {
                    let c1 = a.clamp(0, size);
                    [0, c1, (size - z).clamp(c1, size), size]
                };
                let (sx, sy) = (cuts(p.width(),l, r), cuts(p.height(),t, b,));
                let (dx, dy) = (cuts(w as i32, l, r), cuts(h as i32, t, b));
                for row in 0..3 {
                    for col in 0..3 {
                        let src = (sx[col], sy[row], sx[col + 1] - sx[col], sy[row + 1] - sy [row]);
                        let dst = (dx[col], dy[row], dx[col + 1] - dx[col], dy[row + 1] - dy[row]);
                        draw_piece(cr, p, src, dst);
                    }
                }
            }
            Background::Tiled(p) => {
                //Repeated from the top-left corner over the whole window
                cr.set_source_pixbuf(p, 0.0, 0.0);
                cr.source().set_extend(cairo::Extend::Repeat);
                cr.rectangle(0.0, 0.0, w, h);
                let _ = cr.fill();
            
            }
        }
    }
}

/* Draw the part (x, y, w, h) of the image stretched over the window rectangle (x, y, w, h).
   Empty pieces (a margins of 0) are skipped, as rainmeter does. */
fn draw_piece(cr: &cairo::Context, p: &Pixbuf, (sx, sy, sw, sh): (i32, i32, i32, i32),
                (dx, dy, dw, dh): (i32, i32, i32, i32)) {
    if sw <= 0 || sh <= 0 || dw <= 0 || dh <= 0 {
        return;
    }
    let piece = p.new_subpixbuf(sx, sy, sw, sh); // a view into the same pixels, no copy
    let _ = cr.save();
    cr.translate(dx as f64, dy as f64);
    cr.scale(dw as f64 / sw as f64, dh as f64 / sh as f64);
    cr.set_source_pixbuf(&piece, 0.0, 0.0);
    cr.source().set_extend(cairo::Extend::Pad); // stretched edges keep their color, no fade
    cr.rectangle(0.0, 0.0, sw as f64, sh as f64);
    let _ = cr.fill();
    let _ = cr.restore();
}

const MAX_WINDOW_SIDE: f64 = 16384.0; // a skin can't ask for an absurdly large window
const MAX_STYLES: usize = 16; // parents a single MeterStyle may list

// Rainmeter's limit for the skin's own right-click menu items (ContextTitle ... ContextTitle25)
const MAX_CONTEXT_ITEMS: usize = 25;

/*  One of the skin's own right-click menu items: number n (ContextActionN runs it) with its
    title, or a separator (a title made only of dashes) */
#[derive(Debug, PartialEq)]
pub enum ContextItem {
    Action { n: usize, title: String },
    Separator,
}

pub struct Skin {
    pub measures: Vec<Box<dyn Measure>>,
    pub meters: Vec<Meter>,
    pub update_ms: Option<u64>,                 // None: no more updates (Update below 0, or !setUpdate -1)
    pub invisible_ms: Option<u64>,              // Update=... | Invisible N: the rate while hidden (None: no change)
    pub background: Option<Background>,         // BackgroundMode 0 or 2 (None = 1: nothing painted)
    pub bevel: Option<meter::Bevel>,            //BevelType, BevelColor, BevelColor2, (BackgroudMode=2 only)
    pub width: i32,
    pub height: i32,
    pub dynamic_window: bool,                   // DynamicWindowSize=1
    pub fixed_size: (i32, i32),                 // SkinWidth/SkinHeight (0 = follow the meter)
    pub drag_margins: [i32; 4],                 // DragMargins=Left,Top,Right,Bottom (all 0 = drag anywhere)
    pub background_margins: [i32; 4],           // BackgroundMArgins=Left,Top,Right,Bottom: space around the meters
    pub size_check: bool,                       // a meter bang moved or hid a meter: fit the window at the next redraw
    pub mouse: MouseActions,                    // mouse actions of [Rainmeter], for clicks no meter takes
    pub mouse_over: bool,                       // the mouse is over the skin's window
    pub on_refresh: Option<String>,             // OnRefreshAction, OnUpdateAction and OnCloseAction of [Rainmeter] (none = not set)
    pub on_update: Option<String>,
    pub on_close: Option<String>,
    pub on_focus: Option<String>,
    pub on_unfocus: Option<String>,
    pub on_visibility: Option<String>,          // OnVisibilityChange (Rainmeter's name has no "Action")
    pub vars: HashMap<String, String>,          // the variable table, kept so !SetVariable can change it
    pub file: PathBuf,                          // the skin's .ini, the skins folder and the settings folder:
    pub skins_root: PathBuf,                    // what load() needs to read the skin again for !Refresh
    pub settings_dir: PathBuf,
    pub config: String,                         // the config name, like illustro\Clock (#CURRENTCONFIG#)
    pub source: Rc<str>,                        // the log source: config and file, like illustro\Clock\Clock.ini
    pub groups: Groups,                         // Group= of [Rainmeter]; the manager adds the settins file's
    pub tooltip_hidden: bool,                   // [Rainmeter] ToolTipHidden: the default for meters that don't set their own
    pub context: HashMap<String, String>,       // ContextTitle/ContextAction (2, 3, ...) of [Rainmeter], raw, keys lowercase
    pub blur: bool,                             // Blur=1, then !ShowBlur / !HideBlur: blur behinde the window is on
    pub blur_region: Option<blur::Region>,      // BlurRegion=... shapes (None = the whole window)
    pub defaults: Vec<(&'static str, String)>,  // DefaultWindowX=... and the others, as settings_file keys (see read_defaults [skin.rs#L318])
}

impl Skin {
    // The skin's .ini file name, e.g. "Clock.ini"
    pub fn file_name(&self) -> String {
        file_name(&self.file)
    }

    /*  The action a mouse event at (x, y) in the window runs, if any,
        with the name of the section it belongs to */
    pub fn action_at(&self, x: f64, y: f64, event: MouseEvent) -> Option<(&str, &str)> {
        meter::action_at(&self.meters, &self.mouse, &self.measures, x, y, event)
    }

    /*  The next MousrOverAction / MouseLeaveAction to run after the mouse move to 'pos'
        (None = it left the window), with its section name. See meter::next_move_action [meter.rs#L1398]. */
    pub fn next_move_action(&mut self, pos: Option<(f64, f64)>, step: MouseEvent) -> Option<(String, String)> {
        meter::next_move_action(&mut self.meters, &mut self.mouse, &mut self.mouse_over, &self.measures, pos, step)
    }

    /*  Fills in [#Var] and [&Measure] in an action just before it runs, so it sees the latest
        !SetVariable and the values of that moment. `section` is the action's own section,
        for [#CURRENTSECTION]. */
    pub fn expand_action(&self, section: &str, text: &str) -> String {
        let has_sections = text.contains("[&");
        if !has_sections && !text.contains("[#") && !text.contains("[\\") && !text.contains("[$") {
            return text.to_string(); // the usual case: no copy of the variable table
        }
        let vars = section_vars(&self.vars, section);
        if !has_sections {
            return ini::resolve_nested(text, &vars);
        }
        let values = crate::measure::current_values(&self.measures);
        let geom = Layout::geometry_of(&self.meters, &self.measures);
        ini::resolve_nested_with(text, &vars, &|name| {
            crate::sectionvar::lookup_section(name, &values, &geom)
        })
    }

    // The meter called `name`, for bangs like !HideMeter. Names ignore case, as in Rainmeter.
    pub fn meter_mut(&mut self, name: &str) -> Option<&mut Meter> {
        self.meters.iter_mut().find(|m| m.name().eq_ignore_ascii_case(name))
    }

    /*  !ShowMeter, !HideMeter, !ToggleMeter or change a meter. the meters are 
        placed again now, so an X=0r meter follows at once (Rainmeter works positions out
        each time it needs them), and the window size is checked at the next redraw. */
    pub fn meters_moved(&mut self) {
        self.size_check = true;
        meter::place_all(&mut self.meters, &self.measures);
    }

    /*  The Disabled/Paused state of the measure called `name`, for bangs like
        !DisableMeasure. Names ignore case, as in Rainmeter. */
    pub fn measure_switch(&mut self, name: &str) -> Option<&mut Switch> {
        let m = self.measures.iter_mut().find(|m| m.name().eq_ignore_ascii_case(name))?;
        m.switch_mut()
    }
    // The skin's own right-click menu items, read now, with the variables of the moment
    pub fn context_items(&self) -> Vec<ContextItem> {
        read_context_items(|key| self.context_option(key))
    }

    // The action of custom menu item n, read when it's clicked, as in Rainmeter
    pub fn context_action(&self, n: usize) -> Option<String> {
        let action = self.context_option(&context_key("contextaction", n));
        (!action.is_empty()).then_some(action)
    }

    // one Context... option with #var#, [#var] and [&measure] filled in; "" when not set
    fn context_option(&self, key: &str) -> String {
        let Some(raw) = self.context.get(key) else { return String::new() };
        let text = ini::resolve(raw, &section_vars(&self.vars, "Rainmeter"));
        self.expand_action("Rainmeter", &text)
    }

    /*  What to send for blur (x11pos::set_blur): None = no blur (off, or a BlurRegion with
        nothing in it), an empty lilst = the whole window, else the region's rectangles */
    pub fn blur_rects(&self) -> Option<Vec<[i32; 4]>> {
        if !self.blur {
            return None;
        }
        match &self.blur_region {
            None => Some(Vec::new()),
            Some(region) => Some(region.rects()).filter(|rects| !rects.is_empty()),
        }
    }
}

/* Whether a press at (x, y) may drag the skin, as in Skin.cpp OnNcHitTest:
   a negative left/top count from the far edge, and so does a right/bottom
   bigger than the skin. */
pub fn in_drag_area(margins: [i32; 4], (w,h): (i32, i32), x: f64, y:f64) -> bool {
    let [left, top, right, bottom] = margins;
    let x1 = if left < 0 { left + w } else { left };
    let x2 = if w - right > w { w - right - w } else { w - right };
    let y1 = if top < 0 { top + h } else { top };
    let y2 = if h - bottom > h { h - bottom - h } else { h - bottom };
    x >= x1 as f64 && x < x2 as f64 && y >= y1 as f64 && y < y2 as f64
}

/* Window size = exact bounding box of all meters (Skin.cpp ResizeWindow). 
   A side of 'fixed' (SkinWidth/SkinHeight) above 0 replace that side , as in Rainmeter. */
pub fn window_size(meters: &[Meter], measures: &[Box<dyn Measure>], fixed: (i32, i32),
                    background: Option<&Background>, margins: [i32; 4]) -> (i32, i32) {
    // BackgroundMode=0: the window is the image's size, whatever the meters need
    if let Some(Background::Image(p)) = background {
        let side = |v: i32, fixed: i32| if fixed > 0 { fixed } else { v }.min(MAX_WINDOW_SIDE as i32);
        return (side(p.width(), fixed.0), side(p.height(), fixed.1));
    }
    let [left, top, right_m, bottom_m] = margins.map(f64::from);
    let (mut right, mut bottom) = (left, top);
    for m in meters {
        let (r, b) = m.bounds(measures);
        right = right.max(r);
        bottom = bottom.max(b);
    }
    right += right_m;
    bottom += bottom_m;
    //BackgroundMode=3: never smaller than the image (re3sizeWindow)
    if let Some(Background::Scaled(p, _ ) | Background::Tiled(p)) = background {
        right = right.max(p.width() as f64);
        bottom = bottom.max(p.height() as f64);
    }
    let side = |v: f64, fixed: i32| {
        if fixed > 0 {
            fixed.min(MAX_WINDOW_SIDE as i32)
        } else {
            v.ceil().clamp(1.0, MAX_WINDOW_SIDE) as i32
        }
    };
    (side(right, fixed.0), side(bottom, fixed.1))
}

/*  [Rainmeter] Update=N, or Update=N | Invisible M, as RAinmeter reads it: N and M are
    whole numbers of (formulas), and "Invisible" can be any case. Returns N (1000 when
    missing or bad), M (at least 0; None when not given), and whether the text was valid:
    anything else after N make it invalid, and the caller logs "Invalid Update". */
fn read_update(text: &str) -> (i64, Option<u64>, bool) {
    let number = |t: &str| formula::parse_number(t).ok().map(|n| n as i64);
    let (first, rest) = match text.split_once('|') {
        Some((first, rest)) => (first, Some(rest.trim_start())),
        None => (text, None),
    };
    let update = number(first);
    let first_ok = update.is_some() || first.trim().is_empty(); // empty: the default, no error
    let invisible = rest.and_then(|rest| {
        rest.get(..9) // the first 9 bytes, or None if the text is shorter
            .filter(|word| word.eq_ignore_ascii_case("invisible"))
            .and_then(|_| number(&rest[9..]))
            .map(|m| m.max(0) as u64)
    });
    let ok = first_ok && (rest.is_none() || invisible.is_some());
    (update.unwrap_or(1000), invisible.filter(|_| ok), ok)
}

/*  [Rainmeter] Blur=1: blur behind the window. Returns whether it's on, and the region:
    None = the whole window (no BlurRegion), else the shape of BlurRegion, BlurRegion2, ...
    up to the first empty one, as Rainmeter reads them. A bad shape is logged as a warninhg. */
fn read_blur(get: impl Fn(&str) -> Option<String>) -> (bool, Option<blur::Region>) {
    let on = whole_number(&get("blur").unwrap_or_default(), 0, "Rainmeter", "Blur") != 0;
    if !on {
        return (false, None);
    }
    let mut region: Option<blur::Region> = None;
    for n in 1.. {
        //BlurRegion, then BlurRegion2, BlurRegion3, ...
        let name = if n == 1 { "BlurRegion".to_lowercase() } else { format!("BlurRegion{n}") };
        let Some(text) = get(&name.to_lowercase()).filter(|t| !t.is_empty()) else { break };
        // the first shape makes the region, even if it's ignored
        let shapes = region.get_or_insert_with(blur::Region::default);
        let (shape, warning) = blur::Shape::read(&text);
        if let Some(warning) = warning {
            section_log(Level::Warning, "Rainmeter", &format!("{name}={text}: {warning}"));
        } 
        if let Some(shape) = shape {
            shapes.add(&shape);
        }
    }
    (true, region)
}

/*  The skin's own first-run settings: [Rainmeter] DefaultWindowX=200 and the others, as the
    settings-file keys they become, like ("WindowX", "200"). Only the ones that are set (and
    not empty) count, in Rainmeter's order. The manager writes them into the settings file
    the first time a config is loaded, as Rainmeter's ReadOption does. */
fn read_defaults(get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    //DefaultKek, when it's set and not empty
    let set = |key: &str| get(&format!("default{}", key.to_lowercase())).filter(|v| !v.trim().is_empty());
    let mut out = Vec::new();
    //Positions are kept as written, (formulas) and all: read_skin_settings work them out
    for key in ["WindowX", "WindowY", "AnchorX", "AnchorY"] {
        if let Some(v) = set(key) {
            out.push((key, v.trim().to_string()));
        }
    }
    // Rainmeter logs a broken formula with the key it read: defaultAlwaysOnTop in [Rainmeter]
    let int = |v: &str, default: i32, key: &str| whole_number(v, default, "Rainmeter", &format!("Default{key}"));
    if let Some(v) = set("alwaysOnTop") {
        out.push(("AlwaysOnTop", int(&v, 0, "AlwaysOnTop").to_string()));
    }
    /*  OnHover, or its old name HideOnMouseOver. A broken OnHover formula falls back to
        HideOnMouseOver's value, because Rainmeter read OnHover with that as its defrault. */
    let old = set("HideOnMouseOver").map(|v| int(&v, 0, "HideOnMouseOver"));
    if let Some(v) = set("OnHover").or_else(|| set("HideOnMouseOver")) {
        out.push(("OnHover", int(&v, old.unwrap_or(0), "OnHover").to_string()));
    } else if let Some(n) = old {
        out.push(("OnHover", n.to_string()));
    }
    // On/off settings, with Rainmeter's ReadBool defaults (used when a formula is broken)
    let bools = [("Draggable", 1), ("SnapEdges", 1), ("ClickThrough",0), ("KeepOnScreen", 1), 
    ("SavePosition", 1),("StartHidden", 0), ("AutoSelectScreen", 0)];
    for (key, default) in bools {
        if let Some(v) = set(key) {
            out.push((key, if int(&v, default, key) != 0 { "1" } else { "0" }.to_string()));
        }
    }
    if let Some(v) = set("AlphaValue") {
        out.push(("AlphaValue", int(&v, 255, "AlphaValue").clamp(0, 255).to_string()));
    }
    if let Some(v) = set("FadeDuration") {
        out.push(("FadeDuration", int(&v, 250, "FadeDuration").max(0).to_string()));
    }
    out
}

/*  The variables as one section sees them: everything, plus #CURRENTSECTION#
    set to that section's name. Being a normal variable, it also works inside
    other variables and options inherited through MeterStyle. */
fn section_vars(vars: &HashMap<String, String>, name: &str) -> HashMap<String, String> {
    let mut own = vars.clone();
    own.insert("currentsection".to_string(), name.to_string());
    own
}

// the option name for item n: "contexttitle" for the first, then "contexttitle2", ...
fn context_key(base: &str, n: usize) -> String {
    if n == 1 { base.to_string() } else { format!("{base}{n}") }
}

/*  The custom menu items, Rainmeter's AppendSkinCustomMenu: ContextTitle/ContextAction,
    then ContextTitle2/ContextAction2 and so on, up to 25. The list stops at the first empty
    title, or at the title without an action (a title made only of dashes is a separator and
    needs none). Titles are cut to 30 characters. 'option' reads one option by name. */
fn read_context_items(option: impl Fn(&str) -> String) -> Vec<ContextItem> {
    let mut items = Vec::new();
    for n in 1..=MAX_CONTEXT_ITEMS {
        let title = option(&context_key("contexttitle", n));
        let separator = !title.is_empty() && title.chars().all(|c| c =='-');
        if title.is_empty() || (!separator && option(&context_key("contextaction", n)).is_empty()) {
            break;
        }
        items.push(if separator {
            ContextItem::Separator
        } else {
            ContextItem::Action { n, title: ellipsis(&title, 30) }
        });
    }
    items
}

// Rainmeter's TruncateWithEllipsis: a text longer than 'max' characters keeps max -1 and get "..."
fn ellipsis(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

/*  Every section by lowercase name, built once so MeterStyle lookups don't scan the file.
    If a name appears twice, the first one wins. */
fn section_index(all: &[ini::Section]) -> HashMap<String, &ini::Section> {
    let mut index = HashMap::new();
    for s in all {
        index.entry(s.name.to_lowercase()).or_insert(s);
    }
    index
}

/*  MeterStyle=Parent1|Parent2: builds the meter's full set of options.
    Later parents beat earlier ones, and the meter's own options beat them all. */
fn apply_meter_styles(
    section: &ini::Section,
    index: &HashMap<String, &ini::Section>,
    vars: &HashMap<String, String>,
) -> ini::Section {
    let mut options: HashMap<String, String> = HashMap::new();

    if let Some(list) = section.options.get("meterstyle") {
        let list = ini::resolve(list, vars);
        let mut names = list.split('|').map(str::trim).filter(|n| !n.is_empty());
        /*  by_ref(): take() uses up only the first MAX_STYLES names and leaves the rest
            in `names`, so they can be counted below without ever being stored */
        for name in names.by_ref().take(MAX_STYLES) {
            let Some(parent) = index.get(&name.to_lowercase()) else {
                section_log(Level::Error, &section.name, &format!("MeterStyle '{name}' not found, ignoring it"));
                continue;
            };
            let reserved = parent.name.eq_ignore_ascii_case("rainmeter")
                || parent.name.eq_ignore_ascii_case("variables");
            if reserved || parent.options.contains_key("measure") {
                section_log(Level::Error, &section.name, &format!("'{name}' can't be used as a MeterStyle, ignoring it",));
                continue;
            }
            for (k, v) in &parent.options {
                // The meter type and MeterStyle itself are never inherited (no grandparents)
                if k != "meter" && k != "meterstyle" {
                    options.insert(k.clone(), v.clone());
                }
            }
        }
        let extra = names.count();
        if extra > 0 {
            section_log(Level::Warning, &section.name, &format!("MeterStyle lists {extra} styles too many, only the first {MAX_STYLES} are used"));
        }
    }

    /*  The meter's own options win over everything it inherited. Inherited options
        still hold #CURRENTSECTION# as text; it becomes the child's name when the
        meter resolves its options with its own section_vars. */
    for (k, v) in &section.options {
        options.insert(k.clone(), v.clone());
    }

    ini::Section { name: section.name.clone(), options }
}

// The last part of a path as text, e.g. "Clock.ini" (empty if there is none)
pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// The log source for a skin: its config and file name, like illustro\Clock\Clock.ini
pub fn log_source(config: &str, file: &Path) -> Rc<str> {
    let name = file_name(file);
    format!("{config}\\{name}").into()
}

/*  Both paths must be absolute (canonical), so the folder math below is reliable.
    `first_load` gets the skin's Default... keys as soon as they're read, before any
    measure or meter, so a config's first load can tell [$SkinX] and the others where
    the skin will open, as Rainmeter does. A refresh passes |_| {}. */
pub fn load(skin_file: &Path, skins_root: &Path, settings_dir: &Path, first_load: impl FnOnce(&[(&'static str, String)])) -> Result<Skin, String> {
    // Folder of this .ini; images and other files are looked up relative to it
    let base_dir = skin_file.parent().unwrap_or(Path::new("/")).to_path_buf();

    /*  The "root config" is the top-level folder under Skins (Rainmeter's ROOTCONFIGPATH).
        A skin opened from outside the skins folder uses its own folder instead. */
    let root_config = match skin_file.strip_prefix(skins_root) {
        Ok(rel) => {
            let parts: Vec<_> = rel.components().collect();
            if parts.len() >= 2 {
                skins_root.join(parts[0])
            } else {
                base_dir.clone()
            }
        }
        Err(_) => base_dir.clone(),
    };

    // Built-in variables (keys are lowercase, like everything in the variable table)
    let dir = |p: &Path| format!("{}/", p.display());
    let mut builtin: HashMap<String, String> = HashMap::new();
    builtin.insert("@".to_string(), format!("{}/@Resources/", root_config.display()));
    builtin.insert("currentpath".to_string(), dir(&base_dir));
    builtin.insert("rootconfigpath".to_string(), dir(&root_config));
    builtin.insert("skinspath".to_string(), dir(skins_root));
    builtin.insert("currentfile".to_string(), file_name(skin_file));

    // Config names use backslashes as on Windows (illustro\Clock), since skins pass them to bangs
    let config_name = |p: &Path| match p.strip_prefix(skins_root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('/', "\\"),
        _ => file_name(p),
    };
    let config = config_name(&base_dir);
    builtin.insert("currentconfig".to_string(), config.clone());
    builtin.insert("rootconfig".to_string(), config_name(&root_config));
    builtin.insert("settingspath".to_string(), dir(settings_dir));
    builtin.insert("addonspath".to_string(), dir(&settings_dir.join("Addons")));
    // The program's folder; Rainmeter keeps plugins in a Plugins folder beside it
    let program_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    builtin.insert("programpath".to_string(), dir(&program_dir));
    builtin.insert("pluginspath".to_string(), dir(&program_dir.join("Plugins")));
    builtin.insert("programdrive".to_string(), "/".to_string()); // Linux has no drive letters
    builtin.insert("crlf".to_string(), "\n".to_string());
    // The user's preferred editor, looked up the way Linux programs do
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|e| !e.is_empty()))
        .unwrap_or_else(|| "xdg-open".to_string());
    builtin.insert("configeditor".to_string(), editor);
    builtin.extend(crate::monitors::screen_vars());

    // Read the skin and everything it @Includes (include files must live in the root config)
    let ini = ini::load_with_includes(skin_file, &builtin, &base_dir, &root_config)?;

    // [Variables], now including anything that came from include files, with built-ins on top
    let mut vars: HashMap<String, String> = ini
        .section("Variables")
        .map(|s| s.options.clone())
        .unwrap_or_default();
    vars.extend(builtin);

    /*  [#Name] inside [Variables] values is filled in now, as Rainmeter does when it reads
        that section. Plain #Name# stays, and is still followed later wherever it's used. */
    let snapshot = vars.clone();
    for value in vars.values_mut() {
        if value.contains("[#") || value.contains("[\\") {
            *value = ini::resolve_nested(value, &snapshot);
        }
    }

    // [Rainmeter] options, with #variables# filled in. Read before the measures, as in Rainmeter
    let rm = ini.section("Rainmeter");
    let get = |key: &str| {
        rm.and_then(|s| s.get(key, &vars))
    };
    // DefaultWindowX=... and the others, for a config's first load (see read_defaults [skin.rs#L318])
    let defaults = read_defaults(&get);
    first_load(&defaults);

    // Pass 1: measures
    let mut measures: Vec<Box<dyn Measure>> = Vec::new();
    for section in &ini.sections {
        let Some(kind) = section.options.get("measure") else {
            continue;
        };
        let vars = section_vars(&vars, &section.name);
        let kind = ini::resolve(kind, &vars);
        let inner: Box<dyn Measure> = match kind.to_lowercase().as_str() {
            "cpu" => Box::new(cpu::CpuMeasure::new(&section.name)),
            "physicalmemory" => Box::new(memory::MemoryMeasure::new(&section.name)),
            "time" => Box::new(clock::TimeMeasure::from_options(section, &vars)),
            "calc" => Box::new(calc::CalcMeasure::from_options(section, &vars)),
            other => {
                section_log(Level::Error, &section.name, &format!("unsupported measure type '{other}', skipping"));
                continue;
            }
        };

        /*  MinValue / MaxValue override the measure's own range. Every measure gets a
            Ranged, so a later !SetOption can add them. */
        let mut ranged = Ranged::wrap(inner);
        ranged.read_range(section, &vars);

        // Disabled= / Paused=: the Switch goes outside, so bangs can reach it (switch_mut)
        let flag = |key: &str| section.number(key, &vars).unwrap_or(0.0) != 0.0;
        let switch = Switch::new(Box::new(ranged), flag("disabled"), flag("paused"));
        measures.push(Box::new(switch.with_source(section, &vars)));
    }

    // Like Rainmeter, evaluate every measure once at load, so values exist from the start
    let values = crate::measure::update_all(&mut measures);

    // Fonts must be loaded before the meters, which measure their text when built
    fonts::load_skin_fonts(&root_config.join("@Resources"), &base_dir, |key| {
        rm.and_then(|s| s.get(key, &vars))
    });

    /*  A whole_number option, formulas allowed, as Rainmeter's ReadInt / ReadBool (!= 0).
        all of them default to 0. the key is written as Rainmeter spell it, for the log
        of a broken formula; it's looked up in lower case. */
    let int = |key: &str| whole_number(&get(&key.to_lowercase()).unwrap_or_default(), 0, "Rainmeter", key);
    //AccurateText=1: exact text boxes. 0 (the default) adds GDI+'s spacing, as Rainmeter does
    let accurate_text = int("AccurateText") != 0;

    /*  Pass 2: meters, in order. Each is placed as soon as it is built, so [MeterName:X]
        and relative positions (X=10R) can use the meters before it. */
    let mut meters: Vec<Meter> = Vec::new();
    let mut layout = Layout::new();
    let index = section_index(&ini.sections);
    for section in &ini.sections {
        // Only a section that says Meter= itself is a meter (a style section is just a style)
        if !section.options.contains_key("meter") {
            continue;
        }
        let vars = section_vars(&vars, &section.name);
        // MeterStyle=Parent1|Parent2: inherit options before the meter is built
        let styled = apply_meter_styles(section, &index, &vars);
        if let Some(mut m) =
            Meter::from_section(&styled, &vars, &measures, &values, layout.geometry(), &base_dir)
        {
            m.set_accurate_text(accurate_text);
            layout.place(&mut m, &measures);
            meters.push(m);
        }
    }

    /*  [Rainmeter] section: Update, DynamicWindowSize, BackgroundMode=2 + SolidColor/SolidColor2/GradientAngle
        Update=N | Invisible M (see read_update [skin.rs#L270]); N below 0 = update once at load, then never again */
    let update_text = get("update").unwrap_or_default();
    let (update_ms, invisible_ms, ok) = read_update(&update_text);
    if !ok {
        section_log(Level::Error, "Rainmeter", &format!("Invalid Update: {update_text}"));
    }
    let dynamic_window = int("DynamicWindowSize") != 0;
    // SkinWidth / SkinHeight: whole numbers, formulas allowed; 0 or less = not set
    let fixed_size = (int("SkinWidth"), int("SkinHeight"));
    // Group=A|B: the skin's groups, for bangs like !RefreshGroup
    let groups = Groups::read_group(&get("group").unwrap_or_default());
    // ToolTipHidden=1: tooltips off for every meter that doesn't turn its own back on
    let tooltip_hidden = int("ToolTipHidden") != 0;
    // DragMargins, BackgroundMargins: Rainmeter's ReadRect; missing = all 0
    let rect = |key: &str| get(key).map_or([0;4], |v| four_int(&v));
    let drag_margins = rect("dragmargins");
    let background_margins = rect("backgroundmargins");
    /* BackgroundMode: 0 = image (the default), 1 = nothing, 2 = solid color, 3 = scaled image
       Mode with no Background= becomes 1, as in Skin.cpp. */
    let mode = int("BackgroundMode");
    let background = match mode {
        2 => {
            // SolidColor default to gray (as in skin.cpp), SolideColor2 to SolidColor, GradientAngle to 0
            let gray = meter::Color { r: 128.0 / 255.0, g: 128.0 / 255.0, b: 128.0 / 255.0, a: 1.0 };
            let color = get("solidcolor").and_then(|v| meter::parse_color(&v)).unwrap_or(gray);
            let color2 = get("solidcolor2").and_then(|v| meter::parse_color(&v)).unwrap_or(color);
            let angle = get("gradientangle")
                .and_then(|v| formula::parse_number(&v).ok())
                .filter(|a| a.is_finite())
                .unwrap_or(0.0);
            Some(Background::Solid(meter::Fill { color, color2, angle}))
        }
        0 | 3 | 4 => get("background").filter(|n| !n.trim().is_empty()).and_then(|name|{
            let image = meter::load_image(&name, &base_dir, None, None);
            if image.is_none() {
                section_log(Level::Error, "Rainmeter", &format!("Background image {name} couldn't be loaded"));
            }
            image.map(|p| match mode {
                3 => Background::Scaled(p, background_margins),
                4 => Background::Tiled(p),
                _ => Background::Image(p),
            })
        }),
        _ => None,
    };
    /* BevelType: 0 = none, 1 = raised, 2 = sunken. BevelColor default to withe and
       BevelColor2 to black (skin.cpp). Rainmeter only draws it with BackgroundMode=2 */
    let bevel = if matches!(background, Some(Background::Solid(_))) {
        let white = meter::Color { r: 1.0, g: 1.0, b:1.0, a:1.0};
        let black = meter::Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0};
        let color = get("bevelcolor").and_then(|v| meter::parse_color(&v)).unwrap_or(white);
        let color2 = get("bevelcolor2").and_then(|v| meter::parse_color(&v)).unwrap_or(black);
        meter::Bevel::new(int("BevelType"), color, color2)
    } else {
        None
    };
    let mouse = rm
        .map(|s| MouseActions::read(s, &section_vars(&vars, &s.name)))
        .unwrap_or_default();

    /*  The [Rainmeter] action. Like the mouse action, #Var# is filled in now and
        [#Var] when they run; an empty one counts as not set. */
    let rm_vars = section_vars(&vars, "Rainmeter");
    let action = |key: &str| {
        rm.and_then(|s| s.get(key, &rm_vars))
            .filter(|a| !a.trim().is_empty())
    };
    let on_refresh = action("onrefreshaction");
    let on_update = action("onupdateaction");
    let on_close = action("oncloseaction");
    let on_focus = action("onfocusaction");
    let on_unfocus = action("onunfocusaction");
    let on_visibility = action("onvisibilitychange");

    /*   ContextTitle / ContextAction (2, 3, ...) are kept raw: the menu reads them each time it
        opens, with the variables of the moment, and !SetOption can change them */
    let context: HashMap<String, String> = rm
        .map(|s| s.options.iter().filter(|(k, _)| k.starts_with("context")).map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    // Blur=1, BlurRegion=... (see read_blur [skin.rs#L291])
    let (blur, blur_region) = read_blur(&get);

    let (width, height) = window_size(&meters, &measures, fixed_size, background.as_ref(), background_margins);
    let source = log_source(&config, skin_file);
    Ok(Skin {
        measures,
        meters,
        update_ms: (update_ms >= 0).then(|| (update_ms as u64).max(50)),
        invisible_ms,
        background,
        bevel,
        width,
        height,
        dynamic_window,
        fixed_size,
        drag_margins,
        background_margins,
        size_check: false,
        mouse,
        mouse_over: false,
        on_refresh,
        on_update,
        on_close,
        on_focus,
        on_unfocus,
        on_visibility,
        vars,
        file: skin_file.to_path_buf(),
        skins_root: skins_root.to_path_buf(),
        settings_dir: settings_dir.to_path_buf(),
        config,
        source,
        groups,
        tooltip_hidden,
        context,
        blur,
        blur_region,
        defaults,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(name: &str, options: &[(&str, &str)]) -> ini::Section {
        ini::Section {
            name: name.to_string(),
            options: options
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn get<'a>(s: &'a ini::Section, key: &str) -> Option<&'a str> {
        s.options.get(key).map(|v| v.as_str())
    }

    fn no_vars() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn drag_margins_area() {
        let size = (100, 50);
        assert!(in_drag_area([0, 0, 0, 0], size, 99.0, 49.0)); //default: everywhere
        assert!(!in_drag_area([0, 0, 0, 30], size, 10.0, 25.0)); // bottom 30 px blocked
        assert!(in_drag_area([0, 0, 0, 30], size, 10.0, 19.0));
        assert!(!in_drag_area([-20, 0, 0, 0], size, 70.0, 10.0)); // only the last 20 px
        assert!(in_drag_area([-20, 0, 0, 0], size, 85.0, 10.0,));
    }

    // The example from Rainmeter's own MeterStyle page
    #[test]
    fn child_beats_later_parent_beats_earlier_parent() {
        let all = vec![
            section(
                "MyFirstParent",
                &[
                    ("meter", "String"),
                    ("text", "This is a parent!"),
                    ("x", "10"),
                    ("fontcolor", "255,0,0"),
                    ("stringstyle", "Bold"),
                ],
            ),
            section("MySecondParent", &[("stringstyle", "Italic"), ("fontcolor", "0,255,0")]),
            section(
                "MyChild",
                &[
                    ("meter", "String"),
                    ("meterstyle", "MyFirstParent | MySecondParent"),
                    ("x", "0R"),
                    ("fontcolor", "62,189,255"),
                    ("text", "This is a child!"),
                ],
            ),
        ];
        let merged = apply_meter_styles(&all[2], &section_index(&all), &no_vars());
        assert_eq!(get(&merged, "stringstyle"), Some("Italic"));
        assert_eq!(get(&merged, "fontcolor"), Some("62,189,255"));
        assert_eq!(get(&merged, "x"), Some("0R"));
        assert_eq!(get(&merged, "text"), Some("This is a child!"));
        assert_eq!(get(&merged, "meter"), Some("String"));
        assert_eq!(merged.name, "MyChild");
    }

    #[test]
    fn there_are_no_grandparents() {
        let all = vec![
            section("Grand", &[("fontsize", "20")]),
            section("Parent", &[("meterstyle", "Grand"), ("fontcolor", "1,2,3")]),
            section("Child", &[("meter", "String"), ("meterstyle", "Parent")]),
        ];
        let merged = apply_meter_styles(&all[2], &section_index(&all), &no_vars());
        assert_eq!(get(&merged, "fontcolor"), Some("1,2,3"));
        assert_eq!(get(&merged, "fontsize"), None);
    }

    #[test]
    fn odd_parents_are_ignored() {
        let all = vec![
            section("Variables", &[("secret", "1")]),
            section("SomeMeasure", &[("measure", "CPU"), ("format", "x")]),
            section(
                "Child",
                &[("meter", "Bar"), ("meterstyle", "Variables|SomeMeasure|Nope|"), ("w", "5")],
            ),
        ];
        let merged = apply_meter_styles(&all[2], &section_index(&all), &no_vars());
        assert_eq!(get(&merged, "secret"), None);
        assert_eq!(get(&merged, "format"), None);
        assert_eq!(get(&merged, "w"), Some("5"));
    }

    #[test]
    fn names_ignore_case_and_may_use_variables() {
        let all = vec![
            section("StyleA", &[("fontsize", "12")]),
            section("Child", &[("meter", "String"), ("meterstyle", "#Base#")]),
        ];
        let mut vars = no_vars();
        vars.insert("base".to_string(), "stylea".to_string());
        let merged = apply_meter_styles(&all[1], &section_index(&all), &vars);
        assert_eq!(get(&merged, "fontsize"), Some("12"));
    }

    #[test]
    fn currentsection_is_the_childs_name() {
        let all = vec![
            section("StyleNote", &[("text", "Section: #CurrentSection#")]),
            section("NoteA", &[("meter", "String"), ("meterstyle", "StyleNote")]),
            section(
                "NoteB",
                &[
                    ("meter", "String"),
                    ("meterstyle", "StyleNote"),
                    ("fontcolor", "#CURRENTSECTION#"),
                ],
            ),
        ];
        // Merge the styles, then resolve with the meter's own variables, as load() does
        let resolved = |child: &ini::Section, key: &str| {
            let vars = section_vars(&no_vars(), &child.name);
            let merged = apply_meter_styles(child, &section_index(&all), &vars);
            ini::resolve(get(&merged, key).unwrap(), &vars)
        };
        assert_eq!(resolved(&all[1], "text"), "Section: NoteA");
        assert_eq!(resolved(&all[2], "text"), "Section: NoteB");
        assert_eq!(resolved(&all[2], "fontcolor"), "NoteB");
    }

    #[test]
    fn currentsection_works_inside_other_variables() {
        let mut vars = no_vars();
        vars.insert("label".to_string(), "I am #CURRENTSECTION#".to_string());
        let vars = section_vars(&vars, "MeterA");
        assert_eq!(ini::resolve("#Label#!", &vars), "I am MeterA!");
    }

    #[test]
    fn too_many_parents_are_cut_off() {
        let mut all: Vec<ini::Section> = (0..20)
            .map(|i| section(&format!("S{}", i), &[(format!("o{}", i).as_str(), "1")]))
            .collect();
        let list: Vec<String> = (0..20).map(|i| format!("S{}", i)).collect();
        all.push(section("Child", &[("meter", "String"), ("meterstyle", &list.join("|"))]));
        let merged = apply_meter_styles(all.last().unwrap(), &section_index(&all), &no_vars());
        assert_eq!(get(&merged, "o15"), Some("1"));
        assert_eq!(get(&merged, "o16"), None);
    }

    #[test]
    fn context_items_follow_rainmeter() {
        let read = |pairs: &[(&str, &str)]| {
            let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            read_context_items(|key| map.get(key).cloned().unwrap_or_default())
        };
        let items = read(&[
            ("contexttitle", "Open"), ("contextaction", "[!Log 1]"),
            ("contexttitle2", "---"), // a separator needs no action
            ("contexttitle3", "A very long title that goes on and on"), ("contextaction3", "[!Log 3]"),
            ("contexttitle4", "No action"), // a title without an action ends the list
            ("contexttitle5", "never seen"), ("contextaction5", "[!Log 5]"),
        ]);
        assert_eq!(items, vec![
            ContextItem::Action { n: 1, title: "Open".into() },
            ContextItem::Separator,
            ContextItem::Action { n: 3, title: "A very long title that goes o…".into() },
        ]);
        assert!(read(&[("contextaction", "[!Log 1]")]).is_empty(), "no first title: no items");
    }

    #[test]
    fn update_option() {
        assert_eq!(read_update("500"), (500, None, true));
        assert_eq!(read_update("(250*4)"), (1000, None, true));
        assert_eq!(read_update("-1"), (-1, None, true));
        assert_eq!(read_update("1000 | Invisible 5000"), (1000, Some(5000), true));
        assert_eq!(read_update("1000|invisible(2*0)"), (1000, Some(0), true));
        assert_eq!(read_update("1000 | Invisible -5"), (1000, Some(0), true));
        assert_eq!(read_update("fast"), (1000, None, false));
        assert_eq!(read_update("1000 | Hidden 5000"), (1000, None, false));
        assert_eq!(read_update("1000 |"), (1000, None, false));
    }

    #[test]
    fn blur_option() {
        let blur = |options: &[(&str, &str)]| {
            let (on, region) = read_blur(|key| options.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string()));
            (on, region.map(|r| r.rects()))
        };
        assert_eq!(blur(&[]), (false, None));
        assert_eq!(blur(&[("blur", "1")]), (true, None)); // the whole window
        assert_eq!(blur(&[("blur", "0"), ("blurregion", "1,0,0,10,10")]), (false, None));
        let shapes = [("blur", "1"), ("blurregion", "1,0,0,10,10"), ("blurregion2", "1,20,0,10,10"), ("blurregion4", "1,40,0,10,10")];
        assert_eq!(blur(&shapes), (true, Some(vec![[0, 0, 10, 10], [20, 0, 10, 10]]))); // stops at missing BlurRegion3
        assert_eq!(blur(&[("blur", "1"), ("blurregion", "9,0,0,10,10")]), (true, Some(vec![]))); // a region with nothing in it
    }

    #[test]
    fn default_settings() {
        let defaults = |options: &[(&str, &str)]| {
            read_defaults(|key| options.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
        };
        assert!(defaults(&[]).is_empty());
        let options = [
            ("defaultfadeduration", "-5"),      // 0 or more
            ("defaultwindowx", " (10*2)R "),    // kept as written, only trimmed
            ("defaultdraggable", "(2-2)"),      // a formula, 0 = off
            ("defaultalphavalue", "300"),       // 0 to 255
            ("defaultsnapedges", "5px"),        // the number at the start counts
            ("defaultanchorx", ""),             // empty: not set
            ("defaulthideonmouseover", "2"),    // the old name for OnHover
            ("windowy", "50"),                  // not a Default... key
        ];
        let expected = vec![
            ("WindowX", "(10*2)R".to_string()),
            ("OnHover", "2".to_string()),
            ("Draggable", "0".to_string()),
            ("SnapEdges", "1".to_string()),
            ("AlphaValue", "255".to_string()),
            ("FadeDuration", "0".to_string()),
        ];
        assert_eq!(defaults(&options), expected);
        // OnHover wins over HideOnMouseOver
        assert_eq!(defaults(&[("defaultonhover", "1"), ("defaulthideonmouseover", "2")]), vec![("OnHover", "1".to_string())]);
    }
}