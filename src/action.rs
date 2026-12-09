/*  Action strings, such as LeftMouseUpAction=[!ShowMeter A][!Redraw], and the bangs in them.
    Follows Rainmeter's CommandHandler::ExecuteCommand (Library/CommandHandler.cpp).*/

use crate::{blur, formula, paths, textfile, writekey};
use crate::log::{log, skin_log, Level};
use crate::measure::Measure;
use crate::parse::whole_number;
use crate::position::{eval_formula, ZPos};
use crate::skin::Skin;
use std::path::Path;

// What the window has to do after a bang, since bangs can't reach the window themselves
pub enum After {
    Nothing,
    Redraw,                 // !Redraw: paint the skin as it is now
    Update,                 // !Update: a full update straight away, then paint
    SetUpdate(Option<u64>), // !SetUpdate N: the new Update rate in ms (None = no more updates)
    UpdateMeter(Pick),      // !UpdateMeter Name: update the meters it picks now; no repaint
    UpdateMeasure(Pick),    // !UpdateMeasure Name: the same for a measure
    Refresh,                // !Refresh: read the skin file again from scratch
    Blur,                   // !ShowBlur, !HideBlur, !ToggleBlur, !AddBlur, !RemoveBlur: send the blur again
    Menu(Menu),             // !SkinMenu / !SkinCustomMenu: only the window can show a menu
    Config(ConfigBang),     // a bang that loads or unloads skins: only the manager can do it
    Window(WindowBang),     // a bang that changes a window setting: only the window can do it
}
// which menu !SkinMenu / !SkinCustomMenu shows
#[derive(Debug, PartialEq)]
pub enum Menu {
    Skin,       // !SkinMenu: the whole right-click menu
    Custom,     // !SkinCustomMenu: only the skin's ContextTitle items
}
// which meter or measure !UpdateMeter / !UpdateMeasure (and their group forms) work on
#[derive(Debug, PartialEq)]
pub enum Pick {
    All,            // "*"
    Name(String),   // the first one with this name (any case)
    Group(String),  // every one in this group (A, A|B or A&B)
}

impl Pick {
    /* The bang's argument. Group=Name, or a group bang, means a group; then "*" is just a
        group name, as in Rainmeter.  */
    fn read(arg: &str, by_group: bool) -> Pick {
        match arg.strip_prefix("Group=") {
            Some(group) => Pick::Group(group.to_string()),
            None if by_group => Pick::Group(arg.to_string()),
            None if arg == "*" => Pick::All,
            None => Pick::Name(arg.to_string()),
        }
    }
}

/*  !ZPos, !Draggable, !ClickThrough, !KeepOnScreen, !SnapEdges, !Move. For the settings, the
    number is the bang's argument: 1 on, 0 off, -1 toggle (any other number counts as on). */
#[derive(Debug, PartialEq, Clone)]
pub enum WindowBang {
    ZPos(ZPos),
    Draggable(i32),
    ClickThrough(i32),
    KeepOnScreen(i32),
    SnapEdges(i32),
    Move(i32, i32),             // !Move X Y: where the skin's top-left corner goes (primary monitor = 0,0)
    // !SetWindowPosition X Y [AnchorX AnchorY]: the new texts, a (formula) already worked out
    SetPosition(String, String, Option<(String, String)>),
    SetAnchor(String, String),  // !SetAnchor AnchorX AnchorY: the same, anchors only
    Transparency(u8),           // !SetTransparency: the new alpha, 0 (invisible) to 255; not saved
    FadeDuration(u32),          // !FadeDuration: in ms, used from the next fade on
    Show,                       // !Show, !Hide, !Toggle: show or hide the window (not saved)
    Hide,
    Toggle,
    ShowFade,                   // !ShowFade, !HideFade, !ToggleFade: the same, with a fade
    HideFade,
    ToggleFade,
    ForceVisible,               // !ForceEnableVisibleMode: counts as visible until the next refresh
}

// A setting's new value from one of those numbers and its value now
pub fn flag(n: i32, now: bool) -> bool {
    if n == -1 { !now } else { n != 0 }
}

/*  WindowX/WindowY/AnchorX/AnchorY in a bang, as Rainmeter's ParseFormulaWithModifiers:
    a (formula) worked out, the modifiers kept ("(100+50)R" becomes "150R"); a broken
    formula is logged and kept as typed */
fn window_formula(text: &str) -> String {
    let (text, error) = eval_formula(text);
    if let Some(error) = error {
        skin_log(Level::Error, &error);
    }
    text
}

// !ActivateConfig, !DeactivateConfig, !ToggleConfig, !DeactivateConfigGroup
#[derive(Debug, PartialEq)]
pub enum ConfigBang {
    Activate { config: String, file: Option<String> },
    Deactivate { config: Option<String> }, // None: this skin; "*": every skin
    Toggle { config: String, file: Option<String> },
    DeactivateGroup { group: String }, // "": every skin
}

// Which skin a bang runs on
#[derive(Debug, PartialEq)]
pub enum Target {
    This,               // the skin whose action it is
    Config(String),     // the skin of another config, like illustro\Clock
    Running(String),    // a running skin, by config: !SetWindowPosition's last argument
    All,                // every running skin
    Group(String),      // every running skin in a group, for !RefreshGroup and others
    Nowhere,            // a group bang without its group, or a wrong argument count: reported, nothing run
}

/*  How many arguments each bang takes. One more is the config to run it on, and
    "*" or "" means all skins (Rainmeter's DoBang). None: a bang we don't know yet. */
fn arg_count(bang: &str) -> Option<usize> {
    match bang {
        "redraw" | "update" | "refresh" => Some(0),
        "skinmenu" | "skincustommenu" => Some(0),
        "showblur" | "hideblur" | "toggleblur" => Some(0),
        "show" | "hide" | "toggle" => Some(0),
        "showfade" | "hidefade" | "togglefade" => Some(0),
        "forceenablevisiblemode" => Some(0),
        "addblur" | "removeblur" => Some(1),
        "showmeter" | "hidemeter" | "togglemeter" => Some(1),
        "showmetergroup" | "hidemetergroup" | "togglemetergroup" => Some(1),
        "enablemeasure" | "disablemeasure" | "togglemeasure" => Some(1),
        "updatemeter" | "updatemeasure" => Some(1),
        "updatemetergroup" | "updatemeasuregroup" => Some(1),
        "pausemeasure" | "unpausemeasure" | "togglepausemeasure" => Some(1),
        "enablemeasuregroup" | "disablemeasuregroup" | "togglemeasuregroup" => Some(1),
        "pausemeasuregroup" | "unpausemeasuregroup" | "togglepausemeasuregroup" => Some(1),
        "zpos" | "changezpos" | "draggable" | "clickthrough" | "keeponscreen" | "snapedges" => Some(1),
        "setupdate" => Some(1),
        "settransparency" | "fadeduration" => Some(1),
        "setvariable" | "move" | "setanchor" => Some(2),
        "commandmeasure" | "commandmeasuregroup" => Some(2),
        "movemeter" => Some(3),
        "setoption" => Some(3),
        "setoptiongroup" => Some(3),
        _ => None,
    }
}

/*  Every bang name as Rainmeter spells it (the tables in its CommandHandler.cpp), so
    log lines name a bang the same way whatever case the skin typed: !togglemeter is 
    logged as !ToggleMeter */
const BANG_NAMES: &[&str] = &[
    // the skin's own bangs: skin
    "Refresh", "Redraw", "Update", "SetUpdate", "ForceEnableVisibleMode",
    "Hide", "Show", "Toggle", "HideFade", "ShowFade", "ToggleFade", "FadeDuration",
    "ShowBlur", "HideBlur", "ToggleBlur", "AddBlur", "RemoveBlur", "Move",
    "SetAnchor", "SetWindowPosition", "SetZoomFactor", "ZPos", "ChangeZPos",
    "ClickThrough", "Draggable", "SnapEdges", "KeepOnScreen", "AutoSelectScreen",
    "SetTransparency", "SetVariable", "SetOption", "SkinCustomMenu",
    // measure
    "DisableMeasure", "EnableMeasure", "ToggleMeasure", "PauseMeasure", "UnpauseMeasure",
    "TogglePauseMeasure", "UpdateMeasure", "CommandMeasure", "PluginBang",
    //meter
    "HideMeter", "ShowMeter", "ToggleMeter", "MoveMeter", "UpdateMeter",
    "DisableMouseAction", "ClearMouseAction", "EnableMouseAction", "ToggleMouseAction",
    // group bangs: skin
    "RefreshGroup", "UpdateGroup", "RedrawGroup", "HideGroup", "ShowGroup", "ToggleGroup",
    "HideFadeGroup", "ShowFadeGroup", "ToggleFadeGroup", "FadeDurationGroup", "ZPosGroup",
    "ClickThroughGroup", "DraggableGroup", "SnapEdgesGroup", "KeepOnScreenGroup",
    "AutoSelectScreenGroup", "SetTransparencyGroup", "SetVariableGroup", "SetOptionGroup",
    "DisableMouseActionSkinGroup", "ClearMouseActionSkinGroup",
    "EnableMouseActionSkinGroup", "ToggleMouseActionSkinGroup",
    //measure
    "DisableMeasureGroup", "EnableMeasureGroup", "ToggleMeasureGroup", "PauseMeasureGroup",
    "UpdateMeasureGroup", "UnpauseMeasureGroup", "TogglePauseMeasureGroup",
    "CommandMeasureGroup",
    //meter
    "HideMeterGroup", "ShowMeterGroup", "ToggleMeterGroup", "UpdateMeterGroup",
    "DisableMouseActionGroup", "ClearMouseActionGroup", "EnableMouseActionGroup",
    "ToggleMouseActionGroup", 
    // the program's bangs
    "ActivateConfig", "DeactivateConfig", "ToggleConfig", "DeactivateConfigGroup",
    "WriteKeyValue", "LoadLayout", "SetClip", "SendKey", "SetWallpaper", "About", "Debug",
    "Manage", "SkinMenu", "TrayMenu", "ResetStats", "Log", "RefreshApp", "Quit", "Restart", 
    "EditSkin", "LsBoxHook",
];

// A bang's name as Rainmeter spell it; a name it doesn't know stays as typed
pub fn bang_name(typed: &str) -> &str {
    BANG_NAMES.iter().find(|n| n.eq_ignore_ascii_case(typed)). copied().unwrap_or(typed)
}

// the plain bang a skin group bang runs on each member, like "refresh" for !RefreshGroup
fn group_base(bang: &str) -> Option<&str> {
    let base = bang.strip_suffix("group")?;
    match base {
        "refresh" | "update" | "redraw" | "zpos" | "clickthrough" | "draggable"| "snapedges"
        | "keeponscreen" | "setvariable" | "settransparency" | "fadeduration"
        | "show" | "hide" | "toggle" | "showfade" | "hidefade" | "togglefade" => Some(base),
        _ => None,
    }
}

pub fn target(cmd: &str) -> Target {
    let Some((name, args)) = parse_bang(cmd) else { return Target::This };
    let name = bang_name(name); // log lines spell it as Rainmeter does
    let lower = name.to_ascii_lowercase();
    /*  !RefreshGroup and the other: the group comes after the plain bang's arguments.
        An empty one means every skin, as in Rainmeter. */
    if let Some(base) = group_base(&lower) {
        let count = arg_count(base).unwrap_or(0);
        return match args.get(count).map(String::as_str) {
            None => {
                skin_log(Level::Error, &format!("!{name}: Incorrect number of arguments"));
                Target::Nowhere
            }
            Some("") => Target::All,
            Some(group) => Target::Group(group.to_string()),
        };
    }
    /*  !SetWindowPosition: 2 or 4 arguments act on this skin; with 3 or 5 the last 
        is the config of a running skin ("*" is just a name there, as in Rainmeter). */
    if lower == "setwindowposition" {
        return match args.len() {
            2 | 4 => Target::This,
            3 | 5 => Target::Running(args[args.len() - 1].clone()),
            _ => {
                skin_log(Level::Error, &format!("!{name}: Invalid parameters"));
                Target::Nowhere
            }
        };
    }
    let Some(count) = arg_count(&lower) else { return Target::This };
    match args.get(count).map(String::as_str) {
        None => Target::This,
        Some("" | "*") => Target::All,
        Some(config) => Target::Config(config.to_string()),
    }
}

/*  Runs one command from an action. Only a few bangs are supported so far;
    the others, and programs, are reported and skipped. */
pub fn execute(skin: &mut Skin, cmd: &str) -> After {
    let Some((name, args)) = parse_bang(cmd) else {
        skin_log(Level::Warning, &format!("Running programs isn't supported yet: {cmd}"));
        return After::Nothing;
    };
    let name = bang_name(name); // log lines spell it as Rainmeter does
    // Bang names ignore case: !hidemeter works as well as !HideMeter
    let lower = name.to_ascii_lowercase();
    // A group bang runs as the plain bang: !RefreshGroup refreshes each skin it's sent to
    let lower = group_base(&lower).unwrap_or(&lower).to_string();
    /*  !DisableMeasureGroup and the other measure group bangs run as the plain gang, on every
        measure and meter in the group */
    let (lower, by_group) = match lower.strip_suffix("group") {
        Some(base @ ("enablemeasure" | "disablemeasure" | "togglemeasure" | "pausemeasure"
            | "unpausemeasure" | "togglepausemeasure" | "showmeter" | "hidemeter"
            | "togglemeter" | "updatemeter" | "updatemeasure" | "setoption" | "commandmeasure")) => (base.to_string(), true),
        _ => (lower, false),
    };
    match lower.as_str() {
        "showmeter" | "hidemeter" | "togglemeter" => {
            let Some(meter_name) = args.first() else {
                skin_log(Level::Error, &format!("!{name}: needs the name of a meter"));
                return After::Nothing;
            };
            // Group=Bars work like the group bang, as for the measure bangs
            let (wanted, by_group) = match meter_name.strip_prefix("Group=") {
                Some(group) => (group, true),
                None => (meter_name.as_str(), by_group),
            };
            let mut found = false;
            for meter in skin.meters.iter_mut() {
                let hit = if by_group { meter.in_group(wanted) } else { meter.name().eq_ignore_ascii_case(wanted) };
                if !hit {
                    continue;
                }
                let hide = match lower.as_str() {
                    "showmeter" => false,
                    "hidemeter" => true,
                    _ => !meter.is_hidden(), // toggle: each meter the opposite of now
                };
                meter.set_hidden(hide);
                found = true;
                if !by_group {
                    break; // a name picks one meter
                }
            }
            if found {
                skin.meters_moved(); // the meters after it move now; the window is fitted at the next redraw
            }
            // A group with no meter in it is fine, as in Rainmeter
            if !found && !by_group {
                skin_log(Level::Error, &format!("!{name}: [{meter_name}] not found"));
            }
            After::Nothing // like Rainmeter: seen at the next update or !Redraw
        }
        "enablemeasure" | "disablemeasure" | "togglemeasure" | "pausemeasure" | "unpausemeasure"
        | "togglepausemeasure" => {
            let Some(measure_name) = args.first() else {
                skin_log(Level::Error, &format!("!{name}: needs the name of a measure"));
                return After::Nothing;
            };
            // Group=Clock work like the group bang, as in newer Rainmeter (ConsumeGroupSelector)
            let (wanted, by_group) = match measure_name.strip_prefix("Group=") {
                Some(group) => (group, true),
                None => (measure_name.as_str(), by_group),
            };
            let mut found = false;
            for switch in skin.measures.iter_mut().filter_map(|m| m.switch_mut()) {
                let hit = if by_group { switch.in_group(wanted) } else { switch.name().eq_ignore_ascii_case(wanted) };
                if !hit {
                    continue;
                }
                match lower.as_str() {
                    "enablemeasure" => switch.set_disabled(false),
                    "disablemeasure" => switch.set_disabled(true),
                    "togglemeasure" => switch.set_disabled(!switch.is_disabled()),
                    "pausemeasure" => switch.set_paused(true),
                    "unpausemeasure" => switch.set_paused(false),
                    _ => switch.set_paused(!switch.is_paused()), // togglepausemeasure
                }
                found = true;
                if !by_group {
                    break; // a name picks one measure
                }
            }
            // A group with no measure in it is fine, as in Rainmeter
            if !found && !by_group {
                skin_log(Level::Error, &format!("!{name}: [{measure_name}] not found"));
            }
            After::Nothing // like Rainmeter: seen at the next update
        }
        "commandmeasure" => {
            // !CommandMeasure Measure "Command" [Config] (Rainmeter's Skin::CommandMeasure)
            let source = skin.source.clone();
            let mut args =args;
            /*  Old skins put both in one argument: !CommandMeasure "Measure Command".
                Rainmeter splits it at the first space and warns (CommandHandler.cpp DoBang). */
            if let [only] = args.as_slice()
                && let Some((measure, command)) = only.split_once(' ')
            {
                log(Level::Warning, &source, &format!("!{name}: Two parameters required, only one given"));
                args = vec![measure.to_string(), command.to_string()];
            }
            let [measure_name, command, ..] = args.as_slice() else {
                log(Level::Error, &source, &format!("!{name}: Incorrect number of arguments"));
                return After::Nothing;
            };
            // Group=Name work like the group bang, as in other measure bangs
            let (wanted, by_group) = match measure_name.strip_prefix("Group=") {
                Some(group) => (group, true),
                None => (measure_name.as_str(), by_group),
            };
            let mut found = false;
            for switch in skin.measures.iter_mut().filter_map(|m| m.switch_mut()) {
                let hit = if by_group { switch.in_group(wanted) } else { switch.name().eq_ignore_ascii_case(wanted) };
                if !hit {
                    continue;
                }
                // the measure's own answer, like "Not supported", is a warning
                if let Err(text) = switch.command(command) {
                    log(Level::Warning, &source, &format!("!CommandMeasure: {text}"));
                }
                found = true;
                if !by_group {
                    break; //a name picks one measure
                }
            }
            if !found && !by_group {
                log(Level::Warning, &source, &format!("!Command: [{measure_name}] not found"));
            }
            After::Nothing
        }
        "setoption" => {
            let [section, key, value, ..] = args.as_slice() else {
                skin_log(Level::Error, &format!("!{name}: needs a section, an option and a value"));
                return After::Nothing;
            };
            /*  Group=Name or !SetOptionGroup: every meter, then every measure, in the group,
                as in Rainemeter. A grooup with nothing in it is fine. */
            if let Pick::Group(group) = Pick::read(section, by_group) {
                for meter in skin.meters.iter_mut().filter(|m| m.in_group(&group)) {
                    meter.set_option(key, value);
                }
                for switch in skin.measures.iter_mut().filter_map(|m| m.switch_mut()) {
                    if switch.in_group(&group) {
                        switch.set_option(key, value);
                    }
                }
                return After::Nothing;
            }
            if let Some(meter) = skin.meter_mut(section) {
                meter.set_option(key, value);
            } else if let Some(switch) = skin.measure_switch(section) {
                switch.set_option(key, value);
            } else if section.eq_ignore_ascii_case("rainmeter") {
                /*  Only ContextTitle/ContextAction (2, 3, ...) change while the skin runs, as in 
                    Rainmeter; an empty value removes the option. seen when the menu next open. */
                let key = key.to_lowercase();
                if !key.starts_with("context") {
                    skin_log(Level::Warning, &format!("!{name}: [Rainmeter] {key} can't be changed while the skin runs"));
                } else if value.is_empty() {
                    skin.context.remove(&key);
                } else {
                    skin.context.insert(key, value.clone());
                }
            } else {
                skin_log(Level::Error, &format!("!{name}: [{section}] not found"));
            }
            After::Nothing // like Rainmeter: seen at the next update
        }
        "setvariable" => {
            let [var, value, ..] = args.as_slice() else {
                skin_log(Level::Error, &format!("!{name}: needs a variable name and a value"));
                return After::Nothing;
            };
            // Variable names ignore case: the table keys are lowercase
            let var = var.to_lowercase();
            let value = &variable_value(value);
            for meter in &mut skin.meters {
                meter.set_variable(&var, value);
            }
            for measure in &mut skin.measures {
                if let Some(switch) = measure.switch_mut() {
                    switch.set_variable(&var, value);
                }
            }
            skin.vars.insert(var, value.clone());
            After::Nothing // like Rainmeter: seen at the next update
        }
        "redraw" => After::Redraw,
        "update" => After::Update,
        "setupdate" => {
            let Some(arg) = args.first() else {
                skin_log(Level::Error, &format!("!{name}: Incorrect number of arguments"));
                return After::Nothing;
            };
            // Rainmeter's ParseInt: a number or a (formula), else 1000; -1 or less stop updates
            let n = whole_number(arg, 1000, "", "");
            After::SetUpdate(if n < 0 { None } else { Some((n as u64).max(50)) })
        }
        "updatemeter" | "updatemeasure" => {
            let Some(arg) = args.first() else {
                skin_log(Level::Error, &format!("!{name}: Incorrect number of arguments"));
                return After::Nothing;
            };
            let pick = Pick::read(arg, by_group);
            if lower == "updatemeter" {After::UpdateMeter(pick)} else { After::UpdateMeasure(pick) }
        }
        "refresh" => After::Refresh,
        "skinmenu" => After::Menu(Menu::Skin),
        "skincustommenu" => After::Menu(Menu::Custom),
        "showblur" | "hideblur" | "toggleblur" => {
            // Rainmeter's Showblur / HideBlur; a toggle flips what the skin has now
            skin.blur = match lower.as_str() {
                "showblur" => true,
                "hideblur" => false,
                _ => !skin.blur,
            };
            After::Blur
        }
        "addblur" | "removeblur" => {
            let Some(arg) = args.first() else {
                skin_log(Level::Error, &format!("!{name}: Incorrect nomber of arguments"));
                return After::Nothing;
            };
            let (shape, warning) = blur::Shape::read(arg);
            if let Some(warning) = warning {
                skin_log(Level::Warning, &format!("!{name} {arg}: {warning}"));
            }
            /*  Without a BlurRegion (the whole window, or Blur=0) there is no region to
                change, as in Rainmeter */
            if let (Some(shape), Some(region)) = (shape, skin.blur_region.as_mut()) {
                if lower == "addblur" { region.add(&shape) } else { region.remove(&shape) }
            }
            // sent again only while blur is on, as Rainmeter's "if (IsBlur()) ShowBlur()"
            if skin.blur { After::Blur } else { After::Nothing }
        }
        "activateconfig" | "toggleconfig" => {
            let Some(config) = args.first().cloned() else {
                skin_log(Level::Error, &format!("!{name}: Invalid parameters"));
                return After::Nothing;
            };
            let file = args.get(1).cloned();
            if lower == "activateconfig" {
                After::Config(ConfigBang::Activate { config, file })
            } else {
                After::Config(ConfigBang::Toggle { config, file })
            }
        }
        "deactivateconfig" => {
            After::Config(ConfigBang::Deactivate { config: args.first().cloned() })
        }
        "deactivateconfiggroup" => {
            let Some(group) = args.first().cloned() else {
                skin_log(Level::Error, &format!("!{name}: Invalid parameters"));
                return After::Nothing;
            };
            After::Config(ConfigBang::DeactivateGroup { group })
        }
        "zpos" | "changezpos" | "draggable" | "clickthrough" | "keeponscreen" | "snapedges" => {
            // Rainmeter's ParseInt: a number or a (formula), the fraction dropped; else 0
            let n = args.first().map_or(0, |a| whole_number(a, 0, "", ""));
            After::Window(match lower.as_str() {
                "draggable" => WindowBang::Draggable(n),
                "clickthrough" => WindowBang::ClickThrough(n),
                "keeponscreen" => WindowBang::KeepOnScreen(n),
                "snapedges" => WindowBang::SnapEdges(n),
                _ => WindowBang::ZPos(ZPos::from_number(n)), // !ChangeZPos is the old name
            })
        }
        "move" => {
            let [x, y, ..] = args.as_slice() else {
                skin_log(Level::Error, &format!("!{name}: needs X and Y"));
                return After::Nothing;
            };
            // ParseInt again: a number or a (formula), the fraction dropped; else 0
            let int = |a: &str| whole_number(a, 0, "", "");
            After::Window(WindowBang::Move(int(x), int(y)))
        }
        "setwindowposition" => {
            // the last of 3 or 5 is the config, which target() has already used
            let (x, y, anchor) = match args.as_slice() {
                [x, y] | [x, y, _] => (x, y, None),
                [x, y, ax, ay] | [x, y, ax, ay, _] => (x, y, Some((ax, ay))),
                _ => return After::Nothing, // target() has reported it
            };
            // worked out in Rainmeter's order: X, Y, then the anchors
            let (x, y) = (window_formula(x), window_formula(y));
            let anchor = anchor.map(|(ax, ay)| (window_formula(ax), window_formula(ay)));
            After::Window(WindowBang::SetPosition(x, y, anchor))
        }
        "setanchor" => {
            let [x, y, ..] = args.as_slice() else {
                skin_log(Level::Error, &format!("!{name}: Incorrect number of arguments"));
                return After::Nothing;
            };
            After::Window(WindowBang::SetAnchor(window_formula(x), window_formula(y)))
        }
        "movemeter" => {
            let [x, y, meter_name, ..] = args.as_slice() else {
                skin_log(Level::Error, &format!("!{name}: needs X, Y and the name of the meter"));
                return After::Nothing;
            };
            // X and Y as !Move reads them: a number or a (formula), else 0
            let int = |a: &str| whole_number(a, 0, "", "");
            match skin.meter_mut(meter_name) {
                Some(meter) => {
                    meter.move_to(int(x), int(y));
                    skin.meters_moved();
                }
                None => skin_log(Level::Error, &format!("!{name}: [{meter_name}] not found")),
            }
            After::Nothing // like Rainmeter: seen at the next update or !Redraw
        }
        "show" => After::Window(WindowBang::Show),
        "hide" => After::Window(WindowBang::Hide),
        "toggle" => After::Window(WindowBang::Toggle),
        "showfade" => After::Window(WindowBang::ShowFade),
        "hidefade" => After::Window(WindowBang::HideFade),
        "togglefade" => After::Window(WindowBang::ToggleFade),
        "forceenablevisiblemode" => After::Window(WindowBang::ForceVisible),
        "settransparency" | "fadeduration" => {
            let Some(arg) = args.first() else {
                skin_log(Level::Error, &format!("!{name}: Incorrect number of arguments"));
                return After::Nothing;
            };
            After::Window(if lower == "settransparency" {
                WindowBang::Transparency(whole_number(arg, 255, "", "").clamp(0, 255) as u8)
            } else {
                WindowBang::FadeDuration(whole_number(arg, 0, "", "").max(0) as u32)
            })
        }
        "log" => {
            // !Log "text" [Notice|Warning|Error|Debug] (Rainmeter's DoLogBang). No text: noting
            let Some(message) = args.first() else { return After::Nothing };
            let source = skin.source.clone();
            match args.get(1).map_or(Some(Level::Notice), |kind| Level::parse(kind)) {
                Some(level) => log(level, &source, message),
                None => log(Level::Error, &source, "!Log: Invalid type"),
            }
            After::Nothing
        }
        "writekeyvalue" => {
            // !WriteKeyValue Section Key Value [File] (Rainmeter's DoWriteKeyValueBang)
            let source = skin.source.clone();
            let [section, key, value, rest @ ..] = args.as_slice() else {
                log(Level::Error, &source, "!WriteKeyValue: Invalid parameters");
                return After::Nothing;
            };
            let file = rest.first().map(String::as_str);
            if let Err((level, text)) = write_key_value(skin, section, key, value, file) {
                log(level, &source, &format!("!WriteKeyValue: {text}"));
            }
            After::Nothing
        }
        _ => {
            skin_log(Level::Warning, &format!("!{name} isn't supported yet"));
            After::Nothing
        }
    }
}

/*  Splits an action into the commands it runs, in order: "[!A][!B]" gives "!A" and "!B".
    Brackets inside a bang, such as [MeasureCPU] or [#Var], don't end it, and """text"""
    can hold anything, brackets included. Text between the bracketed bangs is ignored.
    An action that doesn't start with [ is a single command: a bang ("!Refresh") or a program.

    The returned commands are slices of `action`, so nothing is copied. */
pub fn split_bangs(action: &str) -> Vec<&str> {
    let action = action.trim_start();
    if !action.starts_with('[') {
        return if action.is_empty() { Vec::new() } else { vec![action] };
    }

    let bytes = action.as_bytes();
    let mut out = Vec::new();
    /*  Signed on purpose: as in Rainmeter, a stray ] makes it negative, and the
        bangs after it never run. Skins written for Rainmeter rely on the same result. */
    let mut depth: i32 = 0;
    let mut start: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                if depth == 0 {
                    start = Some(i + 1);
                }
                depth += 1;
            }
            b']' => {
                depth -= 1;
                if let (0, Some(s)) = (depth, start) {
                    let cmd = action[s..i].trim_start();
                    if !cmd.is_empty() {
                        out.push(cmd);
                    }
                }
            }
            b'"' if action[i..].starts_with(r#"""""#) => {
                // Jump past the closing """ (if there is none, only the opening one)
                i += 3;
                if let Some(p) = action[i..].find(r#"""""#) {
                    i += p + 3;
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

const TRIPLE: &str = r#"""""#;

/*  Splits one bang into its name and arguments: !SetVariable Color "255, 0, 0" gives
    ("SetVariable", ["Color", "255, 0, 0"]). None if the command isn't a bang.
    Section variables in the arguments ([Measure], [#Var]) are left for the bang to expand. */
pub fn parse_bang(cmd: &str) -> Option<(&str, Vec<String>)> {
    let body = cmd.trim_start().strip_prefix('!')?;
    // Old skins write !RainmeterShowMeter for !ShowMeter
    let body = match body.get(..9) {
        Some(p) if p.eq_ignore_ascii_case("rainmeter") => &body[9..],
        _ => body,
    };
    Some(match body.split_once(' ') {
        Some((name, rest)) => (name, parse_args(rest)),
        None => (body, Vec::new()),
    })
}

/*  The arguments of a bang, as Rainmeter's CommandHandler::ParseString reads them:
     word      up to the next space; any " inside is removed
     "a b"     up to the next "
     """a"b""" up to the next """ followed by a space (or else the last """); quotes stay
    An unclosed quote takes the rest of the text. */
fn parse_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut rest = text;
    while let Some(p) = rest.find(|c| c != ' ') {
        rest = &rest[p..];
        // (the argument, whether its quotes are removed, the text after it)
        let (arg, strip, after) = if let Some(r) = rest.strip_prefix(TRIPLE) {
            match r.find(r#"""" "#) {
                Some(e) => (&r[..e], false, &r[e + 4..]),
                None => match r.rfind(TRIPLE) {
                    Some(e) => (&r[..e], false, &r[e + 3..]),
                    None => (r, false, ""),
                },
            }
        } else if let Some(r) = rest.strip_prefix('"') {
            match r.find('"') {
                Some(e) => (&r[..e], true, &r[e + 1..]),
                None => (r, true, ""),
            }
        } else {
            match rest.find(' ') {
                Some(e) => (&rest[..e], true, &rest[e + 1..]),
                None => (rest, true, ""),
            }
        };
        args.push(if strip { arg.replace('"', "") } else { arg.to_string() });
        rest = after;
    }
    // Rainmeter quirk: text made only of spaces becomes one argument
    if args.is_empty() && !rest.is_empty() {
        args.push(rest.to_string());
    }
    args
}

/*  The value !SetVariable and !WriteKeyValue stores. Like Rainmeter's Skin::SetVariable, a value in
    parentheses is a formula: its result is written with 5 decimals, trailing zeros
    removed ("3.50000" -> "3.5", "2.00000" -> "2"). Anything else, or a formula with
    an error, is stored as written. */
fn variable_value(value: &str) -> String {
    if !(value.starts_with('(') && value.ends_with(')')) {
        return value.to_string();
    }
    match formula::parse_number(value) {
        Ok(n) => {
            let text = format!("{n:.5}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            if text == "-0" { "0".to_string() } else { text.to_string() }
        }
        Err(e) => {
            skin_log(Level::Error, &format!("Formula: {e}: {value}"));
            value.to_string()
        }
    }
}

/*  !WriteKeyValue, following Rainmeter's DoWriteKeyValueBang: the file must already
    exist, be inside the skins folder or the settings folder, and not be read-only.
    Errors come back as (level, message) for the log. */
fn write_key_value(skin: &Skin, section: &str, key: &str, value: &str, file: Option<&str>)
    -> Result<(), (Level, String)> {
    let error = |text: String| (Level::Error, text);
    let path = match file {
        None => skin.file.clone(),
        Some(name) => {
            if name.contains("../") || name.contains("..\\") {
                return Err(error(format!("Illegal path: {name}")));
            }
            let base = skin.file.parent().unwrap_or(&skin.skins_root.as_path());
            paths::find_file(base, name).ok_or_else(|| error(format!("File not found: {name}")))?
        }
    };
    // canonicalize follows symlinks and removes "." parts, so the check below sees the real place
    let real = path.canonicalize().map_err(|_| error(format!("File not found: {}", path.display())))?;
    let inside = |dir: &Path| dir.canonicalize().is_ok_and(|d| real.starts_with(d));
    if !inside(&skin.skins_root) && !inside(&skin.settings_dir) {
        return Err(error(format!("Illegal path: {}", real.display())));
    }
    if real.metadata().is_ok_and(|m| m.permissions().readonly()) {
        return Err((Level::Warning, format!("File is read only: {}", real.display())));
    }
    if [section, key, value].iter().any(|s| s.contains(['\r', '\n', '\0'])) {
        return Err(error(format!("Failed to write to: {} (line breaks can't be written)", real.display())));
    }
    let (text, kind) = textfile::read_text_kind(&real).map_err(error)?;
    let text = writekey::write_key(&text, section, key, &variable_value(value));
    textfile::write_text(&real, &text, kind).map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_bangs() {
        let bang = |cmd: &str| parse_bang(cmd).map(|(n, a)| (n.to_ascii_lowercase(), a));
        // Parsed the way execute() reads them
        assert_eq!(
            bang(r#"!ActivateConfig "illustro\Clock" "Clock.ini""#),
            Some(("activateconfig".to_string(), vec![r"illustro\Clock".to_string(), "Clock.ini".to_string()]))
        );
        assert_eq!(target(r#"!DeactivateConfig "illustro\Clock""#), Target::This);
    }

    #[test]
    fn bang_targets() {
        let config = |c: &str| Target::Config(c.to_string());
        assert_eq!(target("!Refresh"), Target::This);
        assert_eq!(target(r#"!Refresh "illustro\Clock""#), config(r"illustro\Clock"));
        assert_eq!(target("!Refresh *"), Target::All);
        assert_eq!(target(r#"!Refresh """#), Target::All);
        assert_eq!(target("!ShowMeter Graph"), Target::This);
        assert_eq!(target("!ShowMeter Graph Other"), config("Other"));
        assert_eq!(target("!SetVariable N 1"), Target::This);
        assert_eq!(target("!SetVariable N 1 *"), Target::All);
        assert_eq!(target("!RainmeterHideMeter Graph Other"), config("Other"));
        // Bangs we don't know yet, and programs, stay on this skin
        assert_eq!(target("!Log hi Other"), Target::This);
        assert_eq!(target("notepad.exe"), Target::This);
        // The window-setting bangs take one argument, then the config
        assert_eq!(target("!Draggable 0"), Target::This);
        assert_eq!(target("!ZPos 1 *"), Target::All);
        assert_eq!(target("!ClickThrough -1 Other"), config("Other"));
        // The measure bangs take one
        assert_eq!(target("!DisableMeasure CPU"), Target::This);
        assert_eq!(target("!TogglePauseMeasure CPU Other"), config("Other"));
        // and so do their group forms: the group, then the config
        assert_eq!(target("!DisableMeasureGroup clocks"), Target::This);
        assert_eq!(target("!PauseMeasureGroup Clocks Other"), config("Other"));
        assert_eq!(target("!ToggleMeterGroup Bars Other") , config("Other"));
        // The show/hide group bangs take only the group: the plain ones, a config
        assert_eq!(target("!HideFadeGroup test"), Target::Group("test".to_string()));
        assert_eq!(target("!ToggleGroup"), Target::Nowhere);
        assert_eq!(target("!ForceEnableVisibleMode Other"), config("Other"));
        // !CommandMeasure take two: the measure and the command
        assert_eq!(target(r#"!CommandMeasure Script "Run()" Other"#), config("Other"));
        assert_eq!(target(r#"!CommandMeasureGroup Scripts "Run()" Other"#), config("Other"));
        // !SetOption takes three
        assert_eq!(target("!SetOption Label Text Hi"), Target::This);
        assert_eq!(target(r#"!SetOption Label Text "" Other"#), config("Other"));
        // !Move takes two
        assert_eq!(target("!Move 10 20"), Target::This);
        assert_eq!(target("!Move 10 20 Other"), config("Other"));
        // !SetWindowPosition: 2 or 4 for this skin, 3 or 5 end with a running skin's config
        let running = |c: &str| Target::Running(c.to_string());
        assert_eq!(target("!SetWindowPosition 10 20"), Target::This);
        assert_eq!(target("!SetWindowPosition 10 20 50% 50%"), Target::This);
        assert_eq!(target("!SetWindowPosition 10 20 other"), running("other"));
        assert_eq!(target("!SetWindowPosition 10 20 50% 50% other"), running("other"));
        assert_eq!(target("!SetWindowPosition 10 20 *"), running("*"));
        assert_eq!(target("!SetWindowPosition 10"), Target::Nowhere);
        // !SetAnchor take two
        assert_eq!(target("!SetAnchor 0 0 Other"), config("Other"));
    }

    #[test]
    fn group_targets() {
        let group = |g: &str| Target::Group(g.to_string());
        assert_eq!(target("!RefreshGroup Clocks"), group("Clocks"));
        assert_eq!(target(r#"!RedrawGroup "A | B""#), group("A | B"));
        assert_eq!(target("!ZposGroup 1 Clocks"), group("Clocks"));
        assert_eq!(target("!setVariableGroup N 1 Clocks"), group("Clocks"));
        assert_eq!(target(r#"!UpdateGroup """#), Target::All);
        assert_eq!(target("!RefreshGroup"), Target::Nowhere);
        assert_eq!(target("!DraggableGroup 0"), Target::Nowhere);
        // Not a skin group bang: !ShowMeterGroup work on meters (a later item)
        assert_eq!(target("!ShowMeterGroup Clocks"), Target::This);
    }

    #[test]
    fn window_setting_flags() {
        assert!(flag(1, false));
        assert!(!flag(0, true));
        assert!(flag(-1, false)); // toggle
        assert!(!flag(-1, true));
        assert!(flag(5, false)); // any other number is on
    }

    #[test]
    fn set_variable_values() {
        assert_eq!(variable_value("(1+2)"), "3");
        assert_eq!(variable_value("(7/2)"), "3.5");
        assert_eq!(variable_value("(1/3)"), "0.33333");
        assert_eq!(variable_value("Hello"), "Hello");
        assert_eq!(variable_value("(1+"), "(1+"); // not a formula: no closing )
    }

    #[test]
    fn bangs_are_split() {
        assert_eq!(split_bangs("[!ShowMeter A][!Redraw]"), ["!ShowMeter A", "!Redraw"]);
        // Leading spaces are dropped, text between bangs is ignored
        assert_eq!(split_bangs("  [ !A] junk [!B]"), ["!A", "!B"]);
    }

    #[test]
    fn nested_brackets_stay_in_their_bang() {
        assert_eq!(
            split_bangs("[!SetOption Text Text [MeasureCPU]%][!Redraw]"),
            ["!SetOption Text Text [MeasureCPU]%", "!Redraw"]
        );
    }

    #[test]
    fn triple_quotes_hide_brackets() {
        assert_eq!(
            split_bangs(r#"[!Log """a]b[c"""][!Redraw]"#),
            [r#"!Log """a]b[c""""#, "!Redraw"]
        );
    }

    #[test]
    fn single_commands_and_mistakes() {
        assert_eq!(split_bangs("!Refresh"), ["!Refresh"]);
        assert_eq!(split_bangs(r#""https://rainmeter.net""#), [r#""https://rainmeter.net""#]);
        assert!(split_bangs("   ").is_empty());
        assert!(split_bangs("[!A").is_empty(), "an unclosed bang never runs");
        assert!(split_bangs("[]").is_empty());
        // A stray ] stops everything after it, as in Rainmeter
        assert_eq!(split_bangs("[!A]][!B]"), ["!A"]);
    }

    #[test]
    fn bang_names_and_arguments() {
        let bang = |s| parse_bang(s).expect("should be a bang");
        assert_eq!(bang(r#"!SetVariable Color "255, 0, 0""#), ("SetVariable", vec!["Color".into(), "255, 0, 0".into()]));
        assert_eq!(bang("  !RainmeterShowMeter A"), ("ShowMeter", vec!["A".into()]));
        assert_eq!(bang("!Redraw"), ("Redraw", vec![]));
        assert_eq!(parse_bang(r#""https://rainmeter.net""#), None);
        // log lines spell a bang as Rainmeter does
        assert_eq!(bang_name("togglemeter"), "ToggleMeter");
        assert_eq!(bang_name("SETWINDOWPOSITION"), "SetWindowPosition");
        assert_eq!(bang_name("NoSuchBang"), "NoSuchBang");
    }

    #[test]
    fn arguments_follow_rainmeter_quoting() {
        assert_eq!(parse_args(r#"a"b  "c d"e"#), ["ab", "c d", "e"]);
        assert_eq!(parse_args(r#""""say "hi" now""" next"#), [r#"say "hi" now"#, "next"]);
        assert_eq!(parse_args(r#"x """[a]""""#), ["x", "[a]"]);
        assert_eq!(parse_args(r#"Text "unclosed text"#), ["Text", "unclosed text"]);
        assert_eq!(parse_args("  "), ["  "]);
        assert!(parse_args("").is_empty());
    }

    #[test]
    fn update_picks() {
        let name = |n: &str| Pick::Name(n.to_string());
        let group = |g: &str| Pick::Group(g.to_string());
        assert_eq!(Pick::read("*", false), Pick::All);
        assert_eq!(Pick::read("CPU", false), name("CPU"));
        assert_eq!(Pick::read("Group=Bars", false), group("Bars"));
        assert_eq!(Pick::read("Bars", true), group("Bars"));
        assert_eq!(Pick::read("*", true), group("*")); // in a group bang, * is a group name
        assert_eq!(target("!UpdateMeterGroup Bars Other"), Target::Config("Other".to_string()));
        assert_eq!(target("!SetOptionGroup Bars BarColor 255,0,0 Other"), Target::Config("Other".to_string()));
    }
}
