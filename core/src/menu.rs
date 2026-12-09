// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

use crate::game::{player_ped, world_position};
use crate::lang::tr;
use crate::locate::Game;
use crate::log;
use crate::mem::read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub(crate) static KEY_OPEN: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0x77);
pub(crate) static KEY_ACT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0x75);

fn key_name(vk: u16) -> String {
    format!("F{}", vk.saturating_sub(0x6f))
}

fn request_unload() -> String {
    let Some(p) = crate::log::beside("unload.request") else { return "no folder to write the request".into() };
    if std::fs::write(&p, b"").is_err() {
        return "could not write the request".into();
    }
    log!("menu: unload requested");
    if crate::nap(std::time::Duration::from_secs(4)) {
        let _ = std::fs::remove_file(&p);
        return "this loader cannot unload: restart the game once with this build's loader".into();
    }
    "unloading".into()
}

fn next_key(key: &std::sync::atomic::AtomicU16, other: &std::sync::atomic::AtomicU16) -> u16 {
    let mut k = key.load(Ordering::Relaxed);
    loop {
        k = if (0x70..0x7b).contains(&k) { k + 1 } else { 0x70 };
        if k != other.load(Ordering::Relaxed) {
            key.store(k, Ordering::Relaxed);
            return k;
        }
    }
}
const NUM: [u16; 6] = [0x68, 0x62, 0x64, 0x66, 0x65, 0];
const ARROWS: [&[u16]; 6] = [&[0x26], &[0x28], &[0x25], &[0x27], &[0x0d], &[0x08]];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Move(usize),
    Tab,
    Esc,
    Bksp,
    Char(char),
    Jump(i32),
    Tabs(i32),
    Fav,
    Bind(usize),
}

static KEYS: Mutex<std::collections::VecDeque<Key>> = Mutex::new(std::collections::VecDeque::new());
static OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static TYPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

fn nav(vk: u16) -> Option<usize> {
    (0..6).find(|&k| (NUM[k] == vk && vk != 0) || ARROWS[k].contains(&vk)).map(|k| k + 1)
}

fn key_of(vk: u16, typing: bool) -> Option<Key> {
    if typing {
        match vk {
            0x08 => return Some(Key::Bksp),
            0x1b => return Some(Key::Esc),
            0x20 => return Some(Key::Char(' ')),
            0x30..=0x39 | 0x41..=0x5a => return Some(Key::Char((vk as u8).to_ascii_lowercase() as char)),
            _ => {}
        }
    }
    match vk {
        0x31..=0x39 if crate::pressed(0x11) => Some(Key::Bind(usize::from(vk - 0x31))),
        0x46 => Some(Key::Fav),
        0x09 => Some(Key::Tab),
        0x21 => Some(Key::Jump(-10)),
        0x22 => Some(Key::Jump(10)),
        0x24 => Some(Key::Jump(i32::MIN)),
        0x23 => Some(Key::Jump(i32::MAX)),
        0x51 => Some(Key::Tabs(-1)),
        0x45 => Some(Key::Tabs(1)),
        _ => nav(vk).map(Key::Move),
    }
}

unsafe extern "system" fn keyboard(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match std::panic::catch_unwind(|| unsafe { keyboard_inner(code, wp, lp) }) {
        Ok(r) => r,
        Err(_) => unsafe { CallNextHookEx(std::ptr::null_mut(), code, wp, lp) },
    }
}

unsafe fn keyboard_inner(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && OPEN.load(Ordering::Relaxed) && crate::game_focused() {
        let k = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
        let (vk, down, typing) = (k.vkCode as u16, wp == WM_KEYDOWN as usize || wp == WM_SYSKEYDOWN as usize, TYPING.load(Ordering::Relaxed));
        let alt = k.flags & LLKHF_ALTDOWN != 0;
        if let Some(m) = key_of(vk, typing).filter(|_| !alt) {
            if down && let Ok(mut q) = KEYS.try_lock() && q.len() < 32 {
                q.push_back(m);
            }
            if down || matches!(m, Key::Move(_)) {
                return 1;
            }
        } else if typing && down && !alt && !(0x70..=0x87).contains(&vk) && !matches!(vk, 0x5b | 0x5c) {
            return 1;
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wp, lp) }
}
const ROWS: usize = 12;
const CLASS: &str = "palmline_menu";

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Prop,
    Building,
    Vehicle,
    Person,
}

struct Entry {
    name: String,
    hash: u64,
    size: f32,
    path: Vec<String>,
}

#[derive(Clone)]
enum Row {
    Group(String, usize),
    Leaf(usize),
    Action(usize),
    Var(usize),
    VarGroup(&'static str, usize),
    Car(usize),
    Section(usize),
    Pick(usize, usize),
    Search,
    Slot(usize),
    Saved(usize),
    /// A favourite car: its place in `favs::CARS`.
    FavCar(usize),
}

const SYNONYMS: [(&str, &[&str]); 20] = [
    ("defaults", &["reset"]),
    ("criminal", &["jason:", "lucia:"]),
    ("profile", &["jason:", "lucia:"]),
    ("police", &["wanted", "suspect"]),
    ("cop", &["wanted", "suspect", "police"]),
    ("cops", &["wanted", "suspect", "police"]),
    ("stars", &["wanted", "suspect"]),
    ("car", &["vehicle"]),
    ("cars", &["vehicle"]),
    ("tp", &["teleport", "waypoint", "objective"]),
    ("teleport", &["waypoint", "objective", "forward", "position"]),
    ("money", &["cash", "bank"]),
    ("health", &["heal", "god"]),
    ("invincible", &["god", "proof"]),
    ("noclip", &["fly"]),
    ("upgrades", &["tuning", "max out"]),
    ("tune", &["tuning", "max out"]),
    ("skin", &["outfit", "person"]),
    ("color", &["colour", "vignette"]),
    ("colour", &["vignette"]),
];

fn rank(label: &str, section: &str, query: &str) -> Option<u8> {
    let hit = |hay: &str, w: &str| hay.contains(w) || SYNONYMS.iter().any(|(k, alts)| *k == w && alts.iter().any(|a| hay.contains(a)));
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        None
    } else if words.iter().all(|w| hit(label, w)) {
        Some(0)
    } else if words.iter().all(|w| hit(label, w) || hit(section, w)) {
        Some(1)
    } else {
        None
    }
}

fn search_hits<'a>(index: impl Iterator<Item = (&'a str, &'a str)>, query: &str) -> Vec<usize> {
    let q = query.to_lowercase();
    let mut v: Vec<(u8, usize)> = index.enumerate().filter_map(|(i, (l, s))| rank(l, s, &q).map(|r| (r, i))).collect();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

struct Found {
    section: Option<usize>,
    row: Row,
    hay: String,
    sec: String,
}

struct Search {
    text: String,
    hits: Vec<usize>,
    sel: usize,
}

fn section_name(s: Option<usize>) -> &'static str {
    s.map_or(tr("Main menu"), |k| tr(SECTIONS[k].0))
}

fn build_index(m: &Menu) -> Vec<Found> {
    let mk = |section: Option<usize>, row: Row| {
        let words = || (row_view(row_label(m, &row)).0.to_lowercase(), section_name(section).to_lowercase());
        let (mut hay, mut sec) = words();
        if crate::lang::active() {
            let (h, s) = crate::lang::english(words);
            hay = format!("{hay} {h}");
            sec = format!("{sec} {s}");
        }
        Found { section, row, hay, sec }
    };
    let mut v: Vec<Found> = (0..TOP).map(|k| mk(None, Row::Section(k))).collect();
    let in_sub = |i: usize| SECTIONS[TOP..].iter().any(|x| x.2.contains(&i));
    let mut seen = std::collections::HashSet::new();
    for (k, (_, _, rows)) in SECTIONS.iter().enumerate() {
        v.extend(rows.iter().filter(|&&i| (k >= TOP || !in_sub(i)) && seen.insert(i)).map(|&i| mk(Some(k), item_row(i))));
    }
    v
}

fn jump(sel: usize, n: usize, d: i32) -> usize {
    (sel as i64 + d as i64).clamp(0, n.saturating_sub(1) as i64) as usize
}

const TOGGLE: usize = 100;

const SUB: usize = 900;
const TOP: usize = 13;

const FAVORITES: usize = 25;

const SECTIONS: [(&str, &str, &[usize]); 27] = [
    ("Quick", "One key turns a set of options on or off", &[SUB + FAVORITES, 94, 95, 96, 97]),
    ("Player", "Invincible, damage proofs, stamina, focus, fast run, strength, no ragdoll, noclip, fly, heal, armor", &[26, SUB + 13, 28, TOGGLE + 3, TOGGLE + 32, TOGGLE + 50, TOGGLE + 51, TOGGLE + 38, TOGGLE + 1, TOGGLE + 23, TOGGLE + 39, 43, 29, 51, TOGGLE + 16]),
    ("Weapons", "Give all weapons, infinite ammo, no reload, bullets, weapons anywhere", &[49, 27, TOGGLE, SUB + 14, AIM_ROW, TOGGLE + 53, TOGGLE + 24]),
    ("Vehicles", "My vehicles, tuning, looks, controls; spawn, bring, lock, remove", &[SUB + 15, SUB + 16, SUB + 17, SUB + 18, 2, 10, 3, 40, 4, 11]),
    ("Character", "Switch character, play as someone else, your clothes", &[76, 77, SUB + 19, SUB + 24]),
    ("People", "Spawn people and enemies, copy someone, saved people, bodyguards, nearby", &[64, 45, 46, 44, 88, 89, 63, 47, 66, TOGGLE + 54, 48, 61, 54]),
    ("World", "ESP, weather, time, slow motion, traffic and people, riot, anyone can die, spawn props", &[55, 56, 41, TOGGLE + 22, 31, TOGGLE + 46, TOGGLE + 15, TOGGLE + 14, SLOW_ROW, SUB + 20, SUB + 21, TOGGLE + 40, TOGGLE + 41]),
    ("Police", "Wanted level, heat, suspect stars", &[23, 24, 87, 25, TOGGLE + 9, TOGGLE + 17, 52, TOGGLE + 26]),
    ("Teleport", "Waypoint, mission objective, nuke, forward, up, 10 saved positions", &[9, 53, 74, 5, 6, 7]),
    ("Money & Jason & Lucia", "Money; relationship status; Jason's and Lucia's criminal profile", &[SUB + 22, 50, 65, 79]),
    ("Story", "Skip checkpoint, auto-skip on fail, skip cutscenes", &[62, TOGGLE + 28, TOGGLE + 27]),
    ("Camera & GUI", "First person, free camera, hide HUD, see-through me, no black bars, vignette off or a colour", &[TOGGLE + 29, TOGGLE + 35, TOGGLE + 36, TOGGLE + 33, TOGGLE + 42, TOGGLE + 43, TOGGLE + 52, TOGGLE + 47]),
    ("Menu", "Menu position, language, keys, reset everything, unload Palmline", &[SUB + 26, 42, MENU_COLOUR, MENU_SIZE, 98, SUB + 23, 80, 91]),
    ("Damage proofs", "Bullets, fire, blasts, staggers, falls", &[TOGGLE + 19, TOGGLE + 20, TOGGLE + 4, TOGGLE + 18, TOGGLE + 2]),
    ("Bullets", "Fire bullets, explosive bullets", &[TOGGLE + 37, TOGGLE + 10]),
    ("My vehicles", "Your own cars: bring, claim, call, copy, remove, tracker, autopilot", &[71, 22, 34, 20, 21, 32, 72, TAXI]),
    ("Vehicle tuning", "Repair, flip, max out, boost, refuel, fuel, invincible, auto-repair, nitrous", &[30, 36, 33, 37, LAUNCH_CAR, STOP_CAR, TOGGLE + 49, 38, TOGGLE + 21, TOGGLE + 11, TOGGLE + 12, TOGGLE + 7]),
    ("Vehicle looks", "Clean or filthy, random looks, paint, finish, unique looks, variants, dirt colour", &[TOGGLE + 13, 39, 19, 14, TOGGLE + 45, TOGGLE + 48, 15, 18, 16, 17, 12]),
    ("Controls", "Engine, lights, doors, hazard lights, speedometer", &[67, 68, 69, 70, TOGGLE + 44, TOGGLE + 31]),
    ("Playable characters", "Play as Vicki, Mandy, or back to yourself", &[81, 82, 78]),
    ("Traffic", "Remove people, remove traffic, aggressive, kill near, clear area", &[TOGGLE + 5, TOGGLE + 6, TOGGLE + 34, 73, 75]),
    ("Spawn", "Props and buildings", &[0, 1]),
    ("Money", "Cash, bank, wallet & bank status, no wallet limit, empty the bank", &[85, 13, TOGGLE + 30, 35, 86]),
    ("Keys", "Rebind the menu keys", &[92, 93, 99]),
    ("Clothes", "Take off / put back; outfit next, remove piece, put piece back", &[60, 90, 57, 58, 59]),
    ("Favorites", "F on any row adds it here or takes it off; Ctrl + 1-9 on a row gives it a key", &[]),
    ("Profiles", "Three saved sets of switches: save what is on, load it back in one go", &[PROFILE_0, PROFILE_0 + 1, PROFILE_2]),
];

fn parent(k: usize) -> Option<usize> {
    SECTIONS.iter().position(|x| x.2.contains(&(SUB + k)))
}

fn chain(k: usize) -> Vec<usize> {
    let mut v = vec![k];
    while let Some(p) = parent(v[0]) {
        v.insert(0, p);
    }
    v
}

fn item_row(i: usize) -> Row {
    if i >= SUB { Row::Section(i - SUB) } else { Row::Action(i) }
}

const VAR_GROUPS: [&str; 4] = ["Designed looks", "Logos & decals", "Paint liveries", "Props & extras"];

fn var_group(v: &(String, u32, bool)) -> &'static str {
    if v.2 {
        VAR_GROUPS[0]
    } else if v.0.starts_with("decal: ") {
        VAR_GROUPS[1]
    } else if v.0.starts_with("paint: ") {
        VAR_GROUPS[2]
    } else {
        VAR_GROUPS[3]
    }
}

const ROOT: [&str; 100] = [
    "Props", "Buildings", "Spawn a vehicle", "Bring nearest vehicle", "Remove last spawn", "50 m forward", "20 m up", "Saved positions", "(retired: Go to saved position)", "To map waypoint", "Get in last spawned vehicle", "Remove spawned vehicles", "Dirt colour", "Give cash (fill wallet)", "Paint (next colour)", "Paint finish (next)", "Respawn as next variant", "Respawn with next upgrade", "Unique look (next)", "Randomize looks", "Copy an owned car to a free garage", "Remove an owned car", "Make this vehicle mine", "Clear wanted level and heat", "Wanted level +1", "Never wanted",
    "Invincible (god mode)", "Infinite ammo", "Infinite stamina", "Heal", "Fix vehicle", "Time of day",
    "Remove tracker", "Max out upgrades", "Call a vehicle from a garage", "Fill the bank",
    "Flip upright", "Boost forward", "Refuel", "Make vehicle filthy",
    "Lock", "Weather", "Menu position", "Fly speed",
    "Spawn person", "Person", "Count", "Bodyguards", "Dismiss bodyguards", "Give weapons",
    "Relationship status", "Armor", "Suspect stars", "To mission objective", "Nearby people", "ESP", "ESP range",
    "Outfit: next", "Clothes: remove next piece", "Clothes: put back",
    "Take off all clothes", "Bodyguards: no clothes",
    "Skip checkpoint", "Spawn enemies",
    "Quick pick", "Jason", "Guards",
    "Engine on / off", "Lights", "Doors open / shut", "Hazard lights",
    "Bring my vehicle to me", "Autopilot to waypoint",
    "Kill everyone near", "Nuke the waypoint", "Clear area",
    "Switch Jason / Lucia", "Play as nearest person", "Back to yourself", "Lucia", "Reset everything",
    "Play as Vicki", "Play as Mandy",
    "(retired)", "(retired)",
    "Wallet & bank", "Empty the bank", "Max wanted level",
    "Spawn a copy of the nearest person", "Saved people",
    "Put your clothes back on",
    "Unload Palmline", "Open the menu", "Act on a prompt",
    "Drive", "Chaos", "Calm", "Preset keys",
    "Language", "First person on controller",
];

/// Rows added after ROOT filled up to TOGGLE: action `EXTRA + k` is `MORE[k]`.
const EXTRA: usize = 300;
const STOP_CAR: usize = EXTRA;
const MENU_COLOUR: usize = EXTRA + 1;
const MENU_SIZE: usize = EXTRA + 2;
const PROFILE_0: usize = EXTRA + 3;
const PROFILE_2: usize = PROFILE_0 + crate::profiles::COUNT - 1;
const SLOW_ROW: usize = EXTRA + 6;
const LAUNCH_CAR: usize = EXTRA + 7;
const AIM_ROW: usize = EXTRA + 8;
const TAXI: usize = EXTRA + 9;
const MORE: [&str; 10] = ["Stop the car", "Menu colour", "Menu size", "Profile", "Profile", "Profile", "Slow motion speed", "Launch the car", "Aim action", "Taxi to the waypoint"];
const PROFILE_HELP: &str = "Enter: switch everything to this profile (empty: save what is on now); Right: save over it";
const MORE_HELP: [&str; 10] = ["The car you are in stops dead", "Colours of this menu: Left / Right (saved)", "Size of this menu: Left / Right (saved)", PROFILE_HELP, PROFILE_HELP, PROFILE_HELP, "How slow Slow motion goes: Left / Right (saved)", "The car you are in flies up and forward", "Left / Right: what a shot does to whoever or whatever you aim at (story characters are spared)", "Sit in a car: the person picked in People takes the wheel and drives you to the map waypoint"];

/// Steps a menu look setting (colour or size) by one and says what it is now.
fn step_look(i: usize, fwd: bool) -> String {
    let (f, n) = if i == MENU_COLOUR { (&THEME, THEMES.len()) } else { (&SIZE, SIZES.len()) };
    let k = (f.load(Ordering::Relaxed) + if fwd { 1 } else { n - 1 }) % n;
    f.store(k, Ordering::Relaxed);
    look_label(i)
}

fn look_label(i: usize) -> String {
    let v = if i == MENU_COLOUR { THEMES[THEME.load(Ordering::Relaxed) % THEMES.len()].0 } else { SIZES[SIZE.load(Ordering::Relaxed) % SIZES.len()].0 };
    format!("{}: {}", tr(MORE[i - EXTRA]), tr(v))
}

const QUICK_PICKS: [(&str, u64); 11] = [
    ("Mandy", 0x9546_0bfd_b390_7738),
    ("Vicki", 0x6307_3d1e_e4a0_783a),
    ("Cal", 0x78b2_6fde_4636_0cd8),
    ("Brian", 0xb691_2a80_ed6c_91a8),
    ("Dre'Quan", 0x7bec_e054_2858_499b),
    ("Stefanie", 0x8b25_fb11_bca9_0835),
    ("Armored SWAT", 0xe309_3586_4a8f_db5a),
    ("Bodyguard", 0x4c52_6f3b_ba2d_8444),
    ("Legendary bear", 0x0a96_439a_0064_36d6),
    ("Black panther", 0xc6e7_e492_66b1_ee9f),
    ("Two-headed gator", 0x16ce_7804_4eed_2b21),
];
static QUICK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) static CORNER: AtomicUsize = AtomicUsize::new(0);
const CORNERS: [&str; 4] = ["top left", "top right", "bottom left", "bottom right"];

struct Menu {
    open: bool,
    at: Option<Kind>,
    path: Vec<String>,
    sel: Vec<usize>,
    rows: Vec<Row>,
    cats: [Vec<Entry>; 4],
    slots: bool,
    status: String,
    keys: [bool; 6],
    var: Option<(usize, Vec<(String, u32, bool)>)>,
    var_group: Option<&'static str>,
    cars: Option<(usize, Vec<(u64, String)>)>,
    section: Option<usize>,
    pick: Option<usize>,
    index: Vec<Found>,
    search: Option<Search>,
    saved: bool,
}

static MENU: Mutex<Menu> = Mutex::new(Menu {
    open: false,
    at: None,
    path: Vec::new(),
    sel: Vec::new(),
    rows: Vec::new(),
    cats: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
    slots: false,
    status: String::new(),
    keys: [false; 6],
    var: None,
    var_group: None,
    cars: None,
    section: None,
    pick: None,
    index: Vec::new(),
    search: None,
    saved: false,
});
static HWND_: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn is_overlay(h: HWND) -> bool {
    h as usize == HWND_.load(Ordering::Relaxed)
}
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

const VEHICLE_CLASSES: [(u8, &str); 26] = [
    (0, "Compacts"), (1, "Sedans"), (3, "Coupes"), (6, "Sports"), (5, "Sports classics"), (7, "Super"),
    (4, "Muscle cars"), (2, "SUVs"), (29, "Pickups"), (12, "Vans"), (9, "Off-road"), (8, "Motorcycles"),
    (13, "Cycles"), (14, "Boats"), (15, "Helicopters"), (16, "Planes"), (18, "Emergency"), (19, "Military"),
    (27, "Armored"), (26, "Weaponized"), (17, "Service"), (20, "Commercial"), (10, "Industrial"),
    (28, "Industrial"), (11, "Utility"), (21, "Trains"),
];

fn class_rank(group: &str) -> usize {
    VEHICLE_CLASSES.iter().position(|c| c.1 == group).unwrap_or(if group == "Other" { VEHICLE_CLASSES.len() } else { usize::MAX })
}

fn load(file: &str, kind: Kind, keep: impl Fn(&str, f32) -> bool) -> Vec<Entry> {
    let text = crate::props::data_text(file).unwrap_or_default();
    let g = if kind == Kind::Vehicle { crate::locate::find_game() } else { None };
    let mut v: Vec<Entry> = text
        .lines()
        .filter_map(|l| {
            let mut w = l.split(' ');
            let (h, n, s) = (w.next()?, w.next()?, w.next()?);
            let d: Vec<f32> = s.split('x').filter_map(|x| x.parse().ok()).collect();
            let size = d.iter().take(2).cloned().fold(0.0, f32::max);
            if !keep(n, size) {
                return None;
            }
            let hash = u64::from_str_radix(h, 16).ok()?;
            let path: Vec<String> = match kind {
                Kind::Vehicle if n.contains('|') => n.split('|').filter(|p| !p.is_empty()).map(str::to_string).collect(),
                Kind::Vehicle => {
                    let c = g.as_ref().and_then(|g| crate::spawn::model_by_hash(g, hash).and_then(|m| crate::spawn::vehicle_class(g, m)));
                    let group = VEHICLE_CLASSES.iter().find(|v| Some(v.0) == c).map_or("Other", |v| v.1);
                    vec![group.to_string(), n.to_string()]
                }
                _ => n.split('_').map(str::to_string).collect(),
            };
            let name = if kind == Kind::Vehicle { path.last()?.clone() } else { n.to_string() };
            Some(Entry { name, hash, size, path })
        })
        .collect();
    if kind == Kind::Vehicle {
        v.sort_by(|a, b| (class_rank(&a.path[0]), &a.path).cmp(&(class_rank(&b.path[0]), &b.path)));
    } else {
        v.sort_by(|a, b| a.name.cmp(&b.name));
    }
    v.dedup_by(|a, b| a.hash == b.hash);
    v
}

fn load_all(m: &mut Menu) {
    let no_parts = |n: &str| !["_lod", "slod", "proxy", "_shad", "decal", "gi_"].iter().any(|k| n.contains(k));
    m.cats[0] = load("names.txt", Kind::Prop, |n, s| no_parts(n) && s > 0.05);
    m.cats[1] = load("names2.txt", Kind::Building, |n, s| no_parts(n) && s > 0.5);
    m.cats[2] = load("vehicles.txt", Kind::Vehicle, |_, _| true);
    m.cats[3] = people();
    log!("menu: {} props, {} buildings, {} vehicles, {} people", m.cats[0].len(), m.cats[1].len(), m.cats[2].len(), m.cats[3].len());
}

fn people() -> Vec<Entry> {
    const GROUPS: [(&str, &str); 6] = [("cs_", "Story characters"), ("s_", "Service"), ("a_", "Ambient"), ("g_", "Gangs"), ("cr", "Animals"), ("", "Other")];
    let mut v: Vec<(usize, Entry)> = crate::people::models()
        .iter()
        .map(|(k, n)| {
            let (gi, rest, name) = if n == "?" {
                (GROUPS.len(), format!("{k:016x}"), format!("{k:016x}"))
            } else {
                let gi = GROUPS.iter().position(|g| n.starts_with(g.0)).unwrap_or(GROUPS.len() - 1);
                (gi, n[GROUPS[gi].0.len()..].to_string(), n.clone())
            };
            let group = GROUPS.get(gi).map_or("Unnamed", |g| g.1);
            let letter = rest.split('_').find(|t| t.len() > 1).and_then(|t| t.chars().next()).unwrap_or('?').to_ascii_uppercase().to_string();
            (gi, Entry { path: vec![group.into(), letter, name.clone()], name, hash: *k, size: 0.0 })
        })
        .collect();
    v.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
    v.into_iter().map(|x| x.1).collect()
}

const MONEY: usize = 22;
static MONEY_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn rebuild(m: &mut Menu) {
    m.index = build_index(m);
    if m.section == Some(MONEY) {
        MONEY_DIRTY.store(true, Ordering::Relaxed);
    }
    if let Some(w) = m.pick {
        m.rows = (0..5).map(|k| Row::Pick(w, k)).collect();
        return;
    }
    if m.slots {
        m.rows = (0..crate::positions::COUNT).map(Row::Slot).collect();
        return;
    }
    if m.saved {
        m.rows = (0..crate::people::SAVED_COUNT).map(Row::Saved).collect();
        return;
    }
    if let Some((_, l)) = &m.cars {
        m.rows = (0..l.len()).map(Row::Car).collect();
        return;
    }
    if let Some((_, l)) = &m.var {
        m.rows = match m.var_group {
            Some(g) => (1..=l.len()).filter(|&k| var_group(&l[k - 1]) == g).map(Row::Var).collect(),
            None => std::iter::once(Row::Var(0))
                .chain(VAR_GROUPS.iter().map(|&g| Row::VarGroup(g, l.iter().filter(|v| var_group(v) == g).count())).filter(|r| matches!(r, Row::VarGroup(_, n) if *n > 0)))
                .collect(),
        };
        return;
    }
    let Some(kind) = m.at else {
        m.rows = match m.section {
            Some(FAVORITES) => crate::favs::FAVS.lock().unwrap().iter().map(|&i| item_row(i)).chain((0..crate::favs::CARS.lock().unwrap().len()).map(Row::FavCar)).collect(),
            Some(k) => {
                let h = *HERE.lock().unwrap();
                SECTIONS[k].2.iter().filter(|&&i| applies(i, &h)).map(|&i| item_row(i)).collect()
            }
            None => {
                m.section = Some(0);
                return rebuild(m);
            }
        };
        return;
    };
    let entries = &m.cats[kind as usize];
    let d = m.path.len();
    let mut groups: Vec<(String, usize, usize)> = Vec::new();
    let mut leaves = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if e.path.len() <= d || e.path[..d] != m.path[..] {
            continue;
        }
        if e.path.len() == d + 1 {
            leaves.push(i);
            continue;
        }
        match groups.last_mut() {
            Some(g) if g.0 == e.path[d] => {
                g.1 += 1;
                g.2 = i;
            }
            _ => groups.push((e.path[d].clone(), 1, i)),
        }
    }
    m.rows = groups.into_iter().map(|(t, n, i)| if n == 1 { Row::Leaf(i) } else { Row::Group(t, n) }).chain(leaves.into_iter().map(Row::Leaf)).collect();
}

fn row_label(m: &Menu, r: &Row) -> String {
    match r {
        Row::Group(t, n) => {
            let t: &str = match VEHICLE_CLASSES.iter().map(|c| c.1).chain(["Other"]).find(|&c| c == t) { Some(c) => tr(c), None => t };
            format!("{t}  \u{25b8}  ({n})")
        }
        Row::Leaf(i) => m.at.and_then(|k| m.cats[k as usize].get(*i)).map_or(String::new(), |e| {
            if m.at == Some(Kind::Vehicle) && crate::spawn::has_unique_variants(e.hash) { format!("{}  +", e.name) } else { e.name.clone() }
        }),
        Row::Var(0) => tr("Default (traffic look)").into(),
        Row::Var(k) => m.var.as_ref().and_then(|v| v.1.get(k - 1)).map_or(String::new(), |v| v.0.trim_start_matches("decal: ").trim_start_matches("paint: ").replace('_', " ")),
        Row::VarGroup(g, n) => format!("{}  \u{25b8}  ({n})", tr(g)),
        Row::Section(k) => format!("{}  \u{25b8}", tr(SECTIONS[*k].0)),
        Row::Search => tr("Search").into(),
        Row::Slot(k) => crate::positions::label(*k),
        Row::Saved(k) => crate::people::saved_label(*k),
        Row::FavCar(k) => {
            let hash = crate::favs::CARS.lock().unwrap().get(*k).copied().unwrap_or(0);
            m.cats[Kind::Vehicle as usize].iter().find(|e| e.hash == hash).map_or_else(|| format!("{hash:016x}"), |e| e.name.clone())
        }
        Row::Car(k) => m.cars.as_ref().and_then(|c| c.1.get(*k)).map_or(String::new(), |c| c.1.clone()),
        Row::Pick(w, k) => {
            let h = *HERE.lock().unwrap();
            let (name, active) = match (*w, k.checked_sub(1)) {
                (_, None) => (tr("Natural (game decides)"), if *w == 0 { crate::character::BOND.load(Ordering::Relaxed) } else { crate::character::TEMPER[*w - 1].load(Ordering::Relaxed) } == 0),
                (0, Some(s)) => (if s == 1 && h.partners { "Partners in Crime" } else { crate::character::STATES[s] }, crate::character::BOND.load(Ordering::Relaxed) == *k),
                (_, Some(t)) => (crate::character::TEMPERS[t], crate::character::TEMPER[*w - 1].load(Ordering::Relaxed) == *k),
            };
            if active { format!("{name}: on") } else { name.into() }
        }
        Row::Action(i) => match *i {
            0..=2 => format!("{}  \u{25b8}  ({})", tr(ROOT[*i]), m.cats[*i].len()),
            7 | 20 | 21 | 34 | 89 => format!("{}  \u{25b8}", tr(ROOT[*i])),
            50 => format!("{}: {}  \u{25b8}", tr(ROOT[50]), HERE.lock().unwrap().bond),
            65 | 79 => format!("{}: {}  \u{25b8}", tr(ROOT[*i]), HERE.lock().unwrap().tempers[usize::from(*i == 79)]),
            25 => format!("{}: {}", tr(ROOT[25]), if crate::wanted::NEVER.load(std::sync::atomic::Ordering::Relaxed) { "on" } else { "off" }),
            26..=28 => {
                let f = [&crate::player::GOD, &crate::player::AMMO, &crate::player::STAMINA][*i - 26];
                format!("{}: {}", tr(ROOT[*i]), if f.load(std::sync::atomic::Ordering::Relaxed) { "on" } else { "off" })
            }
            t @ (105 | 106) => crate::toggles::level_label(t - 105),
            143 => crate::toggles::vignette_label(),
            k @ (MENU_COLOUR | MENU_SIZE) => look_label(k),
            k @ PROFILE_0..=PROFILE_2 => crate::profiles::label(k - PROFILE_0),
            SLOW_ROW => crate::toggles::slow_label(),
            AIM_ROW => crate::aim::label(),
            k @ EXTRA.. => tr(MORE.get(k - EXTRA).copied().unwrap_or("")).to_string(),
            k @ TOGGLE.. => format!("{}: {}", tr(crate::toggles::NAMES[k - TOGGLE]), if crate::toggles::is_on(k - TOGGLE) { "on" } else { "off" }),
            40 => if HERE.lock().unwrap().locked { tr("Unlock car") } else { tr("Lock car") }.into(),
            41 => format!("{}: {}", tr(ROOT[41]), tr(crate::toggles::WEATHERS[crate::toggles::WEATHER.load(Ordering::Relaxed) as usize % crate::toggles::WEATHERS.len()].0)),
            43 => crate::toggles::fly_label(),
            31 => format!("{}: {}", tr(ROOT[31]), tr(TIMES.get(TIME.load(Ordering::Relaxed).wrapping_sub(1)).map_or("game", |t| t.1))),
            12 => format!("{}: {}", tr(ROOT[12]), tr(DIRTS.get(DIRT.load(Ordering::Relaxed).wrapping_sub(1)).map_or("game", |d| d.0))),
            90 => tr("Put your clothes back on").into(),
            92 => format!("{}: {}", tr(ROOT[92]), key_name(KEY_OPEN.load(Ordering::Relaxed))),
            93 => format!("{}: {}", tr(ROOT[93]), key_name(KEY_ACT.load(Ordering::Relaxed))),
            99 => format!("{}: {}", tr(ROOT[99]), crate::hotkey::pad_label(crate::hotkey::pad_choice())),
            97 => format!("{}: {} + 1 / 2 / 3", tr(ROOT[97]), key_name(KEY_ACT.load(Ordering::Relaxed))),
            85 => match crate::wallet::BALANCES.lock().unwrap().as_str() {
                "" => format!("{}: {}", tr(ROOT[85]), tr("reading...")),
                b => format!("{}: {b}", tr(ROOT[85])),
            },
            68 => crate::car::lights_label(),
            72 => format!("{}: {}", tr(ROOT[72]), if crate::car::AUTOPILOT.load(Ordering::Relaxed) { "on" } else { "off" }),
            70 => format!("{}: {}", tr(ROOT[70]), if crate::car::HAZARDS.load(Ordering::Relaxed) { "on" } else { "off" }),
            52 => match HERE.lock().unwrap().crime {
                0 => format!("{}: {}", tr(ROOT[52]), tr("none")),
                n => format!("{}: {n} / 6", tr(ROOT[52])),
            },
            64 => format!("{}: {}", tr(ROOT[64]), QUICK_PICKS.get(QUICK.load(Ordering::Relaxed).wrapping_sub(1)).map_or(tr("none"), |q| q.0)),
            45 => format!("{}: {}  \u{25b8}  ({})", tr(ROOT[45]), crate::people::model_name(), m.cats[3].len()),
            46 => crate::people::count_label(),
            54 => crate::people::near_label(),
            47 => crate::people::squad_label(),
            66 => crate::people::guard_count_label(),
            55 => crate::esp::label(),
            60 => format!("{}: {}", tr(ROOT[60]), if crate::outfit::active() { "on" } else { "off" }),
            61 => format!("{}: {}", tr(ROOT[61]), if crate::outfit::guards_bare() { "on" } else { "off" }),
            56 => crate::esp::range_label(),
            42 => format!("{}: {}", tr("Menu"), tr(CORNERS[CORNER.load(Ordering::Relaxed) % 4])),
            98 => format!("{}: {}", tr(ROOT[98]), crate::lang::name()),
            9 if !HERE.lock().unwrap().waypoint => format!("{} {}", tr(ROOT[9]), tr("(none set)")),
            32 if TRACKED.load(Ordering::Relaxed) => format!("{}  \u{25cf}  {}", tr(ROOT[32]), tr("advanced tracker in this car")),
            _ => tr(ROOT[*i]).to_string(),
        },
    }
}

fn owned_cars(g: &Game) -> Vec<(u64, String)> {
    let Ok(ped) = crate::game::player_ped(g) else { return Vec::new() };
    let all = crate::garage::items(g, ped);
    let text = |f: &str| crate::props::data_text(f).unwrap_or_default();
    let models: std::collections::HashMap<u32, String> =
        text("vehicle-names.txt").lines().map(|n| (crate::garage::joaat(&format!("vehiclespec_{n}_base_spec_item")), n.to_string())).collect();
    let places: std::collections::HashMap<u32, String> =
        text("property-names.tsv").lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('\t')).filter_map(|(h, n)| Some((u32::from_str_radix(h, 16).ok()?, n.to_string()))).collect();
    let garages = crate::garage::garages(&all);
    crate::garage::cars(&all)
        .into_iter()
        .map(|c| {
            let model = models.get(&c.hash).cloned().unwrap_or_else(|| format!("{:08x}", c.hash));
            let place = garages.iter().find(|gr| gr.item == c.parent).map_or("active car".to_string(), |gr| places.get(&gr.property).cloned().unwrap_or_else(|| format!("garage {:08x}", gr.property)));
            (c.ptr, format!("{model}  @ {place}"))
        })
        .collect()
}

fn me(g: &Game) -> Option<(u64, [f32; 3], [f32; 2])> {
    let ped = player_ped(g).ok()?;
    let (p, rot) = (world_position(ped)?, read::<[[f32; 4]; 3]>(ped + 0x40)?);
    Some((ped, p, [rot[1][0], rot[1][1]]))
}

pub(crate) fn spawn_unique(g: &Game, name: &str, hash: u64, size: f32, set: &str, item: u32, preset: bool) -> String {
    let r = spawn_entry(g, Kind::Vehicle, name, hash, size);
    if preset {
        let v = crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed);
        let n = if v != 0 { crate::spawn::apply_vehicle_preset(g, v, item) } else { 0 };
        return if n > 0 { format!("{r}, {set}") } else { format!("{r} ({set} not applied)") };
    }
    let v = crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed);
    if v != 0 && crate::spawn::install_item(g, v, item) { format!("{r}, {set}") } else { format!("{r} ({set} not installed)") }
}

pub(crate) fn spawn_entry(g: &Game, kind: Kind, name: &str, hash: u64, size: f32) -> String {
    let Some((_, p, f)) = me(g) else { return "no player".into() };
    let Some(model) = crate::spawn::model_by_hash(g, hash) else { return format!("{name}: not in this build") };
    let ahead = match kind {
        Kind::Prop => 1.5 + size / 2.0,
        Kind::Building => 6.0 + size / 2.0,
        Kind::Vehicle | Kind::Person => 2.5 + size / 2.0,
    };
    let centre = [p[0] + f[0] * ahead, p[1] + f[1] * ahead];
    if kind == Kind::Vehicle {
        let bottom = crate::spawn::model_info(g, model).and_then(|mi| crate::mem::read::<f32>(mi + 0x38)).unwrap_or(-0.5);
        let at = [centre[0], centre[1], p[2] - 1.0 - bottom + 0.05];
        let dir = [-f[1], f[0]];
        if let Some(v) = crate::spawn::spawn_vehicle_real(g, model, at, dir) {
            crate::nap(std::time::Duration::from_millis(1500));
            crate::spawn::vehicle_to_world(g, v, at, dir);
            crate::spawn::no_tracker_no_alarm(g, v);
            return format!("spawned {name} (drivable, no tracker, no alarm)");
        }
    }
    let dir = if kind == Kind::Vehicle { [-f[1], f[0]] } else { [-f[0], -f[1]] };
    match crate::spawn::spawn_centered(g, model, centre, p[2] - 1.0, dir) {
        Some(o) => {
            crate::props::remember(o);
            if kind == Kind::Vehicle { format!("spawned {name} (static: the real spawn failed)") } else { format!("spawned {name}") }
        }
        None => format!("{name}: spawn failed (see log)"),
    }
}

fn bring_nearest_vehicle(g: &Game, ped: u64, p: [f32; 3], f: [f32; 2]) -> String {
    let ptr = |a: u64| read::<u64>(a).filter(|&v| crate::mem::ptr_ok(v)).unwrap_or(0);
    let pool = ptr(g.base + g.build.offsets.entity_pools + 2 * 8);
    let (storage, elem, n, flags, occ) = (ptr(pool), u64::from(read::<u32>(pool + 8).unwrap_or(0)), read::<u32>(pool + 0xc).unwrap_or(0), ptr(pool + 0x28), read::<u32>(pool + 0x30).unwrap_or(0));
    let mut best: Option<(f32, u64)> = None;
    for i in 0..u64::from(n) {
        if read::<u32>(flags + i * 4).unwrap_or(0) & occ != occ { continue }
        let v = storage + i * elem;
        let Some(q) = world_position(v) else { continue };
        let d = (q[0] - p[0]).hypot(q[1] - p[1]);
        if (3.0..400.0).contains(&d) && best.is_none_or(|b| d < b.0) { best = Some((d, v)) }
    }
    let Some((d, v)) = best else { return "no vehicle within 400 m".into() };
    let name = read::<u64>(ptr(v + 0x20) + 0x60).unwrap_or(0);
    let to = [p[0] + f[0] * 4.0, p[1] + f[1] * 4.0, p[2] + 0.3];
    let ok = crate::spawn::teleport(g, v, to);
    let _ = ped;
    log!("menu: brought vehicle {v:#x} (model {name:016x}) from {d:.0} m: {ok}");
    if ok { format!("brought a vehicle from {d:.0} m (F to enter)") } else { "teleport failed".into() }
}

/// Sets the toggles of preset `k` (see presets.rs) the way the menu rows do.
fn apply_preset(g: &Game, k: usize) -> String {
    for t in crate::presets::to_flip(k, crate::toggles::is_on) {
        run_action(g, TOGGLE + t);
    }
    format!("{} \u{2713}", tr(crate::presets::PRESETS[k].0))
}

pub(crate) fn run_action(g: &Game, i: usize) -> String {
    if i == 98 {
        return crate::lang::step(true);
    }
    let Some((ped, p, f)) = me(g) else { return "no player".into() };
    match i {
        t @ (105 | 106) => crate::toggles::cycle_level(t - 105),
        143 => crate::toggles::step_vignette(true),
        t if t == TOGGLE + crate::toggles::JETPACK && !crate::toggles::is_on(crate::toggles::JETPACK) && crate::toggles::in_vehicle() => "get out of the car first".into(),
        94..=96 => apply_preset(g, i - 94),
        97 => format!("{} + 1 / 2 / 3", key_name(KEY_ACT.load(Ordering::Relaxed))),
        t if t == TOGGLE + crate::toggles::CRUISE && !crate::toggles::is_on(crate::toggles::CRUISE) && !crate::toggles::in_vehicle() => "get in a car and drive first".into(),
        k @ (MENU_COLOUR | MENU_SIZE) => step_look(k, true),
        SLOW_ROW => crate::toggles::step_slow(true),
        AIM_ROW => crate::aim::step(true),
        k @ PROFILE_0..=PROFILE_2 => crate::profiles::activate(g, k - PROFILE_0, false),
        TAXI if !crate::toggles::in_vehicle() => "get in a car first".into(),
        TAXI => crate::people::taxi(g),
        LAUNCH_CAR if !crate::toggles::in_vehicle() => "get in a car first".into(),
        LAUNCH_CAR => {
            crate::toggles::once(crate::toggles::LAUNCH);
            "launched!".into()
        }
        STOP_CAR if !crate::toggles::in_vehicle() => "get in a car first".into(),
        STOP_CAR => {
            crate::toggles::once(crate::toggles::STOP);
            "stopped".into()
        }
        k @ TOGGLE.. => format!("{} {}", tr(crate::toggles::NAMES[k - TOGGLE]), if crate::toggles::toggle(k - TOGGLE) { tr("on") } else { tr("off") }),
        40 => match crate::spawn::nearest_vehicle(g, 3.0) {
            Some(v) => {
                let base = g.base;
                let r = crate::scriptthread::call(move || {
                    use crate::scriptthread::native;
                    let h = crate::scriptthread::handle_of(base, v);
                    let locked = native(0xB0DB_962C_3798_02EB, &h).is_some_and(|r| r[0] as u32 > 1);
                    native(0xF8A2_AA26_6908_7595, &[h[0], h[1], if locked { 1 } else { 2 }]);
                    native(0xB0DB_962C_3798_02EB, &h).map(|r| r[0] as u32)
                })
                .flatten();
                match r {
                    Some(s) => {
                        HERE.lock().unwrap().locked = s > 1;
                        if s > 1 { format!("car locked ({s})") } else { format!("car unlocked ({s})") }
                    }
                    None => "could not lock".into(),
                }
            }
            None => "get in or next to a car first".into(),
        },
        41 => crate::toggles::next_weather(),
        43 => crate::toggles::cycle_fly(),
        85 => {
            crate::wallet::refresh(g);
            crate::wallet::BALANCES.lock().unwrap().clone()
        }
        86 => {
            static ARMED: Mutex<Option<std::time::Instant>> = Mutex::new(None);
            if !ARMED.lock().unwrap().take().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3)) {
                *ARMED.lock().unwrap() = Some(std::time::Instant::now());
                return "Press again to empty the bank (the money is gone for good)".into();
            }
            crate::wallet::empty_bank(g)
        }
        87 => crate::wanted::max_out(g, ped),
        88 => crate::people::copy_nearest(g),
        91 => {
            static ARMED: Mutex<Option<std::time::Instant>> = Mutex::new(None);
            if !ARMED.lock().unwrap().take().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3)) {
                *ARMED.lock().unwrap() = Some(std::time::Instant::now());
                return "Press again to unload Palmline (back after a game restart)".into();
            }
            request_unload()
        }
        92 => format!("open the menu: {}", key_name(next_key(&KEY_OPEN, &KEY_ACT))),
        93 => format!("act on a prompt: {}", key_name(next_key(&KEY_ACT, &KEY_OPEN))),
        99 => format!("{}: {}", tr(ROOT[99]), crate::hotkey::step_pad(true)),
        89 => (0..crate::people::SAVED_COUNT).map(crate::people::saved_label).collect::<Vec<_>>().join(" | "),
        67 => crate::car::engine(),
        68 => crate::car::lights(),
        69 => crate::car::doors(),
        70 => crate::car::hazards(),
        71 => crate::car::bring_mine(g),
        72 => crate::car::autopilot(g),
        73 => crate::world::kill_near(g),
        74 => crate::world::nuke(g),
        75 => crate::world::clear_area(g),
        76 => crate::swap::switch_lead(),
        77 => crate::swap::play_nearest(g),
        78 => crate::swap::back_to_me(),
        81 => crate::swap::play_as(g, QUICK_PICKS[1].1, "Vicki"),
        82 => crate::swap::play_as(g, QUICK_PICKS[0].1, "Mandy"),
        44 => crate::people::spawn(g),
        63 => crate::people::spawn_enemies(g),
        57 => crate::outfit::next_outfit(g),
        58 => crate::outfit::remove_piece(g),
        59 => crate::outfit::put_back(g),
        60 => crate::outfit::toggle(g),
        61 => crate::outfit::toggle_guards(g),
        46 => crate::people::cycle_count(),
        47 => crate::people::bodyguards(g),
        66 => crate::people::cycle_guard_count(),
        48 => crate::people::dismiss(g),
        49 => crate::people::give_weapons(g),
        51 => crate::character::armour(g),
        52 => crate::wanted::next_crime_tier(),
        53 => match crate::spawn::route_end(&crate::spawn::MISSION_GPS_SLOTS) {
            Some([x, y, _]) => teleport_xy(g, ped, x, y, "the mission objective"),
            None => "no mission route on the GPS".into(),
        },
        54 => crate::people::act_on_nearby(g),
        55 => crate::esp::cycle(),
        56 => crate::esp::cycle_range(),
        62 => crate::mission::skip(),
        42 => {
            let c = (CORNER.load(Ordering::Relaxed) + 1) % 4;
            CORNER.store(c, Ordering::Relaxed);
            format!("{}: {}", tr("Menu"), tr(CORNERS[c]))
        }
        3 => bring_nearest_vehicle(g, ped, p, f),
        23 => crate::wanted::clear_all(),
        24 => {
            let n = crate::wanted::level(g, ped).unwrap_or(0) + 1;
            if !crate::wanted::set_level(g, ped, n) {
                return "could not set the wanted level".into();
            }
            crate::nap(std::time::Duration::from_millis(500));
            match crate::wanted::level(g, ped).unwrap_or(0) {
                0 => "wanted level stays 0 (never wanted or police ignore me is on)".into(),
                now => format!("wanted level {now}"),
            }
        }
        25 => {
            let on = !crate::wanted::NEVER.load(std::sync::atomic::Ordering::Relaxed);
            crate::wanted::set_never(g, ped, on);
            format!("never wanted {}", if on { "on" } else { "off" })
        }
        26..=28 => {
            let f = [&crate::player::GOD, &crate::player::AMMO, &crate::player::STAMINA][i - 26];
            let on = !f.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
            match i {
                26 => crate::player::set_god(g, ped, on),
                27 => crate::player::set_ammo(g, ped, on),
                _ => crate::player::set_stamina(g, ped, on),
            }
            format!("{} {}", ROOT[i], if on { "on" } else { "off" })
        }
        29 => if crate::player::heal(g, ped) { "healed".into() } else { "could not heal".into() },
        30 => match crate::spawn::nearest_vehicle(g, 3.0) {
            Some(v) if crate::player::fix_car(g, v) => "car repaired".into(),
            _ => "get in or next to a car first".into(),
        },
        31 => time_of_day(g, true),
        32 => match crate::spawn::nearest_vehicle(g, 3.0) {
            Some(v) => match crate::spawn::clear_slot(g, v, crate::spawn::TRACKER_SLOT) {
                0 => "this car has no tracker".into(),
                _ => "tracker removed".into(),
            },
            None => "get in or next to a car first".into(),
        },
        22 => match crate::spawn::nearest_vehicle(g, 3.0) {
            Some(veh) => crate::garage::make_active(g, ped, veh).unwrap_or_else(|e| format!("not made yours: {e}")),
            None => "get in a car first".into(),
        },
        4 => {
            crate::props::remove_last();
            "removed last spawn".into()
        }
        5 | 6 => {
            let (e, car) = carried(g, ped);
            let p = if car { crate::game::world_position(e).unwrap_or(p) } else { p };
            let to = if i == 5 { [p[0] + f[0] * 50.0, p[1] + f[1] * 50.0, p[2]] } else { [p[0], p[1], p[2] + 20.0] };
            if !crate::spawn::teleport(g, e, to) {
                return "teleport failed".into();
            }
            if car && i == 5 {
                crate::scriptthread::entity_cmd(g.base, e, crate::scriptthread::SET_VEHICLE_ON_GROUND_PROPERLY, &[0, 0, 0]);
            }
            format!("{}{}", ROOT[i], if car { ", with your car" } else { "" })
        }
        80 => {
            static ARMED: Mutex<Option<std::time::Instant>> = Mutex::new(None);
            let armed = ARMED.lock().unwrap().take().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3));
            if !armed {
                *ARMED.lock().unwrap() = Some(std::time::Instant::now());
                return "Press again to reset everything".into();
            }
            crate::settings::reset_all(g)
        }
        7 => (0..crate::positions::COUNT).map(crate::positions::label).collect::<Vec<_>>().join(" | "),
        9 => teleport_waypoint(g, ped),
        10 => match crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed) {
            0 => "no vehicle spawned yet".into(),
            v if crate::spawn::seat_driver(g, ped, v) => "in the driver's seat".into(),
            _ => "could not seat the player".into(),
        },
        11 => format!("removed {} spawned vehicles", crate::spawn::delete_spawned_vehicles(g)),
        12 => dirt_colour(g, true),
        13 => {
            let n = crate::wallet::fill_amount();
            if crate::spawn::give_cash(g, ped, n) { format!("wallet: +${n}") } else { "the wallet is already full".into() }
        }
        64 => quick_pick(true),
        90 if !crate::outfit::active() => "you are dressed".into(),
        90 => crate::outfit::toggle(g),
        36..=39 => {
            if !crate::toggles::in_vehicle() {
                return "get in a car first".into();
            }
            let before = if i == 38 { crate::toggles::fuel() } else { None };
            crate::toggles::once([crate::toggles::FLIP, crate::toggles::BOOST, crate::toggles::REFUEL, crate::toggles::FILTHY][i - 36]);
            if let Some(before) = before {
                crate::nap(std::time::Duration::from_millis(300));
                return crate::toggles::fuel().map_or("tank full".into(), |f| format!("tank {} -> {f}", before.split(" /").next().unwrap_or("")));
            }
            ["flipped", "boost!", "tank full", "as filthy as it gets"][i - 36].into()
        }
        35 => match crate::spawn::fill_bank(g, ped) {
            Ok((a, b)) if b > a => format!("bank ${a} -> ${b}"),
            Ok((a, _)) => format!("the bank is full (${a})"),
            Err(e) => e,
        },
        14 => {
            let v = crate::spawn::nearest_vehicle(g, 3.0).unwrap_or_else(|| crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed));
            if v == 0 {
                return "no vehicle".into();
            }
            crate::spawn::set_paint(g, v, None).map_or("could not paint".into(), |h| format!("paint {h:#x}"))
        }
        15 => {
            let v = crate::spawn::nearest_vehicle(g, 3.0).unwrap_or_else(|| crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed));
            if v == 0 {
                return "no vehicle".into();
            }
            crate::spawn::set_finish(g, v, None).map_or("could not change finish".into(), |h| format!("finish {h:#x}"))
        }
        16 => {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let v = crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed);
            let Some(hash) = crate::mem::read::<u64>(v + 0x20).and_then(|mi| crate::mem::read::<u64>(mi + 0x60)).filter(|_| v != 0) else { return "no vehicle spawned yet".into() };
            let presets = crate::spawn::presets_of(g, hash);
            if presets.is_empty() {
                return "this model has no variation presets".into();
            }
            let i = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % presets.len();
            crate::spawn::PRESET.store(presets[i], std::sync::atomic::Ordering::Relaxed);
            crate::spawn::delete_one(g, v);
            format!("variant {}/{} ({:#x}): {}", i + 1, presets.len(), presets[i], spawn_entry(g, Kind::Vehicle, "variant", hash, 5.0))
        }
        17 => {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let v = crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed);
            let Some(hash) = crate::mem::read::<u64>(v + 0x20).and_then(|mi| crate::mem::read::<u64>(mi + 0x60)).filter(|_| v != 0) else { return "no vehicle spawned yet".into() };
            let parts = crate::spawn::parts_of(g, hash);
            if parts.is_empty() {
                return "this model has no part presets".into();
            }
            let i = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % parts.len();
            let whole = crate::spawn::LAST_PRESET.load(std::sync::atomic::Ordering::Relaxed);
            crate::spawn::PRESET.store(whole, std::sync::atomic::Ordering::Relaxed);
            crate::spawn::HOLDER_SET.lock().unwrap().push((2, 0xffff_ffff_0000_0000 | u64::from(parts[i])));
            crate::spawn::delete_one(g, v);
            format!("upgrade {}/{} ({:#x}): {}", i + 1, parts.len(), parts[i], spawn_entry(g, Kind::Vehicle, "upgrade", hash, 5.0))
        }
        18 => {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let v = crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed);
            let Some(hash) = crate::mem::read::<u64>(v + 0x20).and_then(|mi| crate::mem::read::<u64>(mi + 0x60)).filter(|_| v != 0) else { return "no vehicle spawned yet".into() };
            let list = crate::spawn::unique_variants(g, hash);
            if list.is_empty() {
                return "no unique variants listed for this model".into();
            }
            let i = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % list.len();
            let (name, item, preset) = &list[i];
            crate::spawn::delete_one(g, v);
            let r = spawn_entry(g, Kind::Vehicle, "variant", hash, 5.0);
            let v = crate::spawn::LAST_VEHICLE.load(std::sync::atomic::Ordering::Relaxed);
            let ok = if *preset { crate::spawn::apply_vehicle_preset(g, v, *item) > 0 } else { crate::spawn::install_item(g, v, *item) };
            if ok { format!("{name} ({}/{}): {r}", i + 1, list.len()) } else { format!("{name}: could not install") }
        }
        19 | 33 => match crate::spawn::nearest_vehicle(g, 6.0) {
            Some(v) => crate::spawn::randomize(g, v, i == 33),
            None => "no vehicle within 6 m".into(),
        },
        _ => String::new(),
    }
}

fn step1(v: usize, n: usize, fwd: bool) -> usize {
    if fwd { v % n + 1 } else if v <= 1 { n } else { v - 1 }
}

const TIMES: [(i32, &str); 4] = [(7, "morning"), (12, "noon"), (19, "evening"), (0, "midnight")];
static TIME: AtomicUsize = AtomicUsize::new(0);

/// The hour of the time of day picked on the World page, if one is.
pub(crate) fn picked_hour() -> Option<u32> {
    TIMES.get(TIME.load(Ordering::Relaxed).wrapping_sub(1)).map(|t| t.0 as u32)
}

fn time_of_day(g: &Game, fwd: bool) -> String {
    let k = step1(TIME.load(Ordering::Relaxed), TIMES.len(), fwd);
    TIME.store(k, Ordering::Relaxed);
    let (h, name) = TIMES[k - 1];
    crate::player::set_time(g, h);
    crate::toggles::CLOCK_MIN.store(h as u32 * 60, Ordering::Relaxed);
    format!("time: {name} ({h}:00)")
}

const DIRTS: [(&str, [f32; 3]); 6] = [("red", [0.8, 0.02, 0.02]), ("blue", [0.02, 0.1, 0.8]), ("green", [0.05, 0.6, 0.08]), ("gold", [0.8, 0.55, 0.1]), ("white", [0.9, 0.9, 0.9]), ("black", [0.02, 0.02, 0.02])];
static DIRT: AtomicUsize = AtomicUsize::new(0);

fn dirt_colour(g: &Game, fwd: bool) -> String {
    let v = crate::spawn::LAST_VEHICLE.load(Ordering::Relaxed);
    if v == 0 {
        return "no vehicle spawned yet".into();
    }
    let k = step1(DIRT.load(Ordering::Relaxed), DIRTS.len(), fwd);
    DIRT.store(k, Ordering::Relaxed);
    let (name, rgb) = DIRTS[k - 1];
    if crate::spawn::set_dirt_colour(g, v, rgb) { format!("dirt colour {name}") } else { "could not recolour".into() }
}

fn quick_pick(fwd: bool) -> String {
    let k = step1(QUICK.load(Ordering::Relaxed), QUICK_PICKS.len(), fwd);
    QUICK.store(k, Ordering::Relaxed);
    let (name, key) = QUICK_PICKS[k - 1];
    crate::people::choose(key, name)
}

fn slider(i: usize) -> Option<(Option<usize>, usize)> {
    use crate::{esp, people, toggles};
    let at = |v: usize, n: usize| Some((Some(v % n), n));
    let at1 = |v: usize, n: usize| Some((v.checked_sub(1), n));
    match i {
        43 => at(toggles::FLY_SPEED.load(Ordering::Relaxed) as usize, toggles::FLY.len()),
        t @ (105 | 106) => at(toggles::LEVEL[t - 105].load(Ordering::Relaxed) as usize, toggles::LEVELS.len()),
        143 => at(toggles::VIGNETTE.load(Ordering::Relaxed) as usize, toggles::VIGNETTES.len()),
        41 => at(toggles::WEATHER.load(Ordering::Relaxed) as usize, toggles::WEATHERS.len()),
        55 => at(esp::MODE.load(Ordering::Relaxed), esp::MODES.len()),
        56 => at(esp::RANGE.load(Ordering::Relaxed), 4),
        46 => at(people::COUNT.load(Ordering::Relaxed), people::COUNTS.len()),
        66 => at(people::GUARD_COUNT.load(Ordering::Relaxed), people::GUARD_SIZES.len()),
        42 => at(CORNER.load(Ordering::Relaxed), CORNERS.len()),
        MENU_COLOUR => at(THEME.load(Ordering::Relaxed), THEMES.len()),
        MENU_SIZE => at(SIZE.load(Ordering::Relaxed), SIZES.len()),
        SLOW_ROW => at(toggles::SLOW_SPEED.load(Ordering::Relaxed) as usize, toggles::SLOW_SPEEDS.len()),
        AIM_ROW => at(crate::aim::ACTION.load(Ordering::Relaxed), crate::aim::ACTIONS.len()),
        98 => Some((Some(crate::lang::slider().0), crate::lang::slider().1)),
        99 => at(crate::hotkey::pad_choice(), crate::hotkey::PAD_CHOICES.len()),
        52 => at(HERE.lock().unwrap().crime, 7),
        31 => at1(TIME.load(Ordering::Relaxed), TIMES.len()),
        12 => at1(DIRT.load(Ordering::Relaxed), DIRTS.len()),
        64 => at1(QUICK.load(Ordering::Relaxed), QUICK_PICKS.len()),
        _ => None,
    }
}

fn slide_back(g: &Game, i: usize) -> String {
    use crate::{esp, people, toggles};
    match i {
        43 => toggles::prev_fly(),
        t @ (105 | 106) => toggles::prev_level(t - 105),
        143 => toggles::step_vignette(false),
        41 => toggles::prev_weather(),
        55 => esp::prev(),
        56 => esp::prev_range(),
        46 => people::prev_count(),
        66 => people::prev_guard_count(),
        42 => {
            let c = (CORNER.load(Ordering::Relaxed) + CORNERS.len() - 1) % CORNERS.len();
            CORNER.store(c, Ordering::Relaxed);
            format!("{}: {}", tr("Menu"), tr(CORNERS[c]))
        }
        k @ (MENU_COLOUR | MENU_SIZE) => step_look(k, false),
        SLOW_ROW => crate::toggles::step_slow(false),
        AIM_ROW => crate::aim::step(false),
        98 => crate::lang::step(false),
        99 => format!("{}: {}", tr(ROOT[99]), crate::hotkey::step_pad(false)),
        52 => crate::wanted::prev_crime_tier(),
        31 => time_of_day(g, false),
        12 => dirt_colour(g, false),
        64 => quick_pick(false),
        _ => String::new(),
    }
}

pub(crate) fn teleport_waypoint(g: &Game, ped: u64) -> String {
    let Some([x, y]) = crate::spawn::waypoint(g) else { return "no waypoint set on the map".into() };
    teleport_xy(g, ped, x, y, "the waypoint")
}

fn teleport_xy(g: &Game, ped: u64, x: f32, y: f32, what: &str) -> String {
    let z = crate::spawn::ground_z(g, x, y, 1000.0).unwrap_or(100.0);
    let (e, car) = carried(g, ped);
    if !crate::spawn::teleport(g, e, [x, y, z + 2.0]) {
        return "teleport failed".into();
    }
    let hold = |on: u64| crate::scriptthread::entity_cmd(g.base, e, 0x294E_68AB_8261_0485, &[on]);
    hold(1);
    crate::nap(std::time::Duration::from_millis(2000));
    if let Some(z2) = crate::spawn::ground_z(g, x, y, z + 50.0) {
        crate::spawn::teleport(g, e, [x, y, z2 + 1.2]);
    }
    hold(0);
    if car {
        crate::scriptthread::entity_cmd(g.base, e, crate::scriptthread::SET_VEHICLE_ON_GROUND_PROPERLY, &[0, 0, 0]);
    }
    log!("menu: teleport to {what} {x:.0}, {y:.0} (ground {z:.1}, car {car})");
    if car { format!("at {what} {x:.0}, {y:.0}, with your car") } else { format!("at {what} {x:.0}, {y:.0}") }
}

pub(crate) fn carried(g: &Game, ped: u64) -> (u64, bool) {
    match crate::toggles::in_vehicle().then(|| crate::spawn::nearest_vehicle(g, 3.0)).flatten() {
        Some(v) => (v, true),
        None => (ped, false),
    }
}

static TRACKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, Default, PartialEq)]
struct Here {
    car: bool,
    damaged: bool,
    flipped: bool,
    wanted: bool,
    hurt: bool,
    locked: bool,
    inside: bool,
    bond: &'static str,
    partners: bool,
    tempers: [&'static str; 2],
    crime: usize,
    waypoint: bool,
    route: bool,
}
static HERE: Mutex<Here> = Mutex::new(Here { car: false, damaged: false, flipped: false, wanted: false, hurt: false, locked: false, inside: false, bond: "", partners: false, tempers: ["", ""], crime: 0, waypoint: false, route: false });

fn sense(g: &Game) -> Here {
    let near = crate::spawn::nearest_vehicle(g, 3.0);
    TRACKED.store(near.is_some_and(|v| crate::spawn::has_item(g, v, crate::spawn::ADVANCED_TRACKER)), Ordering::Relaxed);
    let base = g.base;
    crate::scriptthread::call(move || {
        use crate::scriptthread::{PLAYER_PED_ID, native};
        let lo = |r: Option<[u64; 4]>| r.map_or(0.0, |r| f32::from_bits(r[0] as u32));
        let Some(r) = native(PLAYER_PED_ID, &[]) else { return Here::default() };
        let p = [r[0], r[1]];
        let inside = native(0xE5D1_5782_9F6B_52FE, &[p[0], p[1], 0]).map(|r| [r[0], r[1]]).filter(|v| v[0] != 0);
        let car = inside.or(near.map(|v| crate::scriptthread::handle_of(base, v)));
        let int = |r: Option<[u64; 4]>| r.map_or(0, |r| r[0] as u32 as i32);
        let health = int(native(0x158C_3F08_7DC9_7878, &p));
        let max = int(native(0x17CD_B10C_B8FF_5BE9, &p));
        Here {
            car: car.is_some(),
            damaged: car.is_some_and(|v| lo(native(0x81CC_3E91_BDEE_C47A, &v)) < 0.99),
            flipped: car.is_some_and(|v| lo(native(0xAE9F_3C41_A9C6_7419, &v)) < 0.5),
            wanted: int(native(0xF674_0262_543A_CD06, &p)) > 0 || crate::wanted::heat_left(p),
            hurt: max > 0 && health < max,
            locked: car.is_some_and(|v| native(0xB0DB_962C_3798_02EB, &v).is_some_and(|r| r[0] as u32 > 1)),
            inside: inside.is_some(),
            bond: crate::character::bond_label(),
            partners: crate::character::partners(),
            tempers: [crate::character::temper_label(0), crate::character::temper_label(1)],
            crime: crate::wanted::crime_tier(p),
            waypoint: native(crate::scriptthread::IS_WAYPOINT_ACTIVE, &[]).is_some_and(|r| r[0] & 0xff != 0),
            route: crate::spawn::MISSION_GPS_SLOTS.iter().any(|&s| native(0xA622_71C0_366E_CBA9, &[s]).is_some_and(|r| r[0] & 0xff != 0)),
        }
    })
    .unwrap_or_default()
}

fn applies(i: usize, h: &Here) -> bool {
    match i {
        32 => TRACKED.load(Ordering::Relaxed),
        30 => h.car && h.damaged,
        36 => h.car && h.flipped,
        37 | 38 | 39 | 40 | 12 | 14..=19 | 33 | 121 => h.car,
        67..=70 | 72 | STOP_CAR | LAUNCH_CAR | TAXI => h.inside,
        23 => h.wanted,
        29 => h.hurt,
        9 => true,
        53 => h.route,
        74 => h.waypoint,
        78 => crate::swap::is_borrowed(),
        90 => crate::outfit::active(),
        48 => crate::people::has_guards(),
        _ => true,
    }
}

fn refresh_here(g: &Game) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if !MENU.lock().unwrap().open {
        return;
    }
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let h = sense(g);
    let changed = std::mem::replace(&mut *HERE.lock().unwrap(), h) != h;
    let mut m = MENU.lock().unwrap();
    if changed && m.at.is_none() && m.var.is_none() && m.cars.is_none() && m.pick.is_none() && !m.slots && !m.saved {
        let level = m.sel.len() - 1;
        let was = m.rows.get(m.sel[level]).cloned();
        rebuild(&mut m);
        let at = was.and_then(|w| m.rows.iter().position(|r| std::mem::discriminant(r) == std::mem::discriminant(&w) && row_key(r) == row_key(&w)));
        m.sel[level] = at.unwrap_or(m.sel[level].min(m.rows.len().saturating_sub(1)));
    }
}

static PROMPT: Mutex<Option<(&'static str, Option<usize>, usize, std::time::Instant)>> = Mutex::new(None);
static TOAST_CLOSED: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
const PROMPT_FOR: std::time::Duration = std::time::Duration::from_secs(6);

fn watch(g: &Game) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    if MENU.lock().unwrap().open {
        return;
    }
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let tracked_before = TRACKED.load(Ordering::Relaxed);
    let h = sense(g);
    let before = std::mem::replace(&mut *HERE.lock().unwrap(), h);
    let tracked = TRACKED.load(Ordering::Relaxed);
    let new = if tracked && !tracked_before {
        Some(("Advanced tracker in this car", None, 32))
    } else if h.car && h.flipped && !before.flipped {
        Some(("Car on its side", Some(16), 36))
    } else if h.wanted && !before.wanted {
        Some(("Wanted: clear stars and heat", Some(7), 23))
    } else if h.locked && !h.inside && !before.locked {
        Some(("Locked car", Some(3), 40))
    } else {
        None
    };
    if let Some((text, section, action)) = new {
        *PROMPT.lock().unwrap() = Some((text, section, action, std::time::Instant::now()));
    }
}

fn closed_banner() -> Option<(String, bool)> {
    if let Some((t, ..)) = prompt() {
        return Some((t.to_string(), true));
    }
    let mut r = TOAST_CLOSED.lock().unwrap();
    if r.as_ref().is_some_and(|(_, t)| t.elapsed() > std::time::Duration::from_secs(3)) {
        *r = None;
    }
    r.as_ref().map(|(s, _)| (s.clone(), false))
}

fn prompt() -> Option<(&'static str, Option<usize>, usize)> {
    let mut p = PROMPT.lock().unwrap();
    if p.is_some_and(|(.., t)| t.elapsed() > PROMPT_FOR) {
        *p = None;
    }
    p.map(|(text, s, a, _)| (text, s, a))
}

/// The item number F and Ctrl + 1-9 remember a row by: an action, or SUB + page.
fn item_id(r: &Row) -> Option<usize> {
    match r {
        Row::Action(i) => Some(*i),
        Row::Section(k) if *k != FAVORITES => Some(SUB + k),
        _ => None,
    }
}

/// F or Ctrl + 1-9 on a row: favourite it, or give it a key. Says what happened.
fn mark_row(id: usize, k: Key) -> String {
    let name = if id >= SUB { tr(SECTIONS[id - SUB].0).to_string() } else { tr(row_name(id)).to_string() };
    match k {
        Key::Fav => {
            let on = crate::favs::flip(&mut crate::favs::FAVS.lock().unwrap(), id);
            format!("{name}: {}", if on { tr("added to Favorites") } else { tr("taken off Favorites") })
        }
        Key::Bind(n) => {
            let on = crate::favs::bind(&mut crate::favs::BINDS.lock().unwrap(), n, id);
            if on { format!("Ctrl+{}: {name}", n + 1) } else { format!("Ctrl+{}: {}", n + 1, tr("free")) }
        }
        _ => String::new(),
    }
}

/// The car a row stands for (a car in the vehicle list, or a favourite car): its model key and name.
fn car_row(m: &Menu, i: usize) -> Option<(u64, String)> {
    let cars = &m.cats[Kind::Vehicle as usize];
    match m.rows.get(i)? {
        Row::Leaf(e) if m.at == Some(Kind::Vehicle) => cars.get(*e).map(|e| (e.hash, e.name.clone())),
        Row::FavCar(k) => {
            let hash = crate::favs::CARS.lock().unwrap().get(*k).copied()?;
            Some((hash, cars.iter().find(|e| e.hash == hash).map_or_else(|| format!("{hash:016x}"), |e| e.name.clone())))
        }
        _ => None,
    }
}

/// A row's English name from its item number.
fn row_name(i: usize) -> &'static str {
    match i {
        TOGGLE..EXTRA => crate::toggles::NAMES.get(i - TOGGLE).copied().unwrap_or(""),
        EXTRA.. => MORE.get(i - EXTRA).copied().unwrap_or(""),
        _ => ROOT.get(i).copied().unwrap_or(""),
    }
}

/// True when `id` is a row the menu still has (for saved favourites and keys).
pub(crate) fn valid_item(id: usize) -> bool {
    if id >= SUB {
        return id - SUB < SECTIONS.len() && id - SUB != FAVORITES;
    }
    let n = row_name(id);
    !n.is_empty() && !n.starts_with("(retired") && !n.starts_with("Retired")
}

fn row_key(r: &Row) -> usize {
    match r {
        Row::Action(i) | Row::Section(i) => *i,
        _ => usize::MAX,
    }
}

pub fn tick(g: &Game) {
    let now = [crate::pressed(KEY_OPEN.load(Ordering::Relaxed)), false, false, false, false, false];
    let press = KEYS.lock().unwrap().pop_front();
    let mut job: Option<Box<dyn FnOnce() -> String>> = None;
    crate::outfit::note_player(g);
    refresh_here(g);
    watch(g);
    {
        static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let down = crate::pressed(KEY_ACT.load(Ordering::Relaxed));
        if down && !HELD.swap(true, Ordering::Relaxed) {
            if let Some((_, _, action)) = prompt() {
                *PROMPT.lock().unwrap() = None;
                let s = run_action(g, action);
                log!("menu: prompt: {s}");
                MENU.lock().unwrap().status = s.clone();
                *TOAST_CLOSED.lock().unwrap() = Some((s, std::time::Instant::now()));
            }
        } else if !down {
            HELD.store(false, Ordering::Relaxed);
        }
        static DIGITS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
        let now: u8 = (0..3).filter(|&k| crate::pressed(0x31 + k as u16)).fold(0, |b, k| b | 1 << k);
        let fresh = now & !DIGITS.swap(now, Ordering::Relaxed);
        if down && let Some(k) = (0..3).find(|&k| fresh >> k & 1 == 1) {
            let s = apply_preset(g, k);
            log!("menu: preset key: {s}");
            MENU.lock().unwrap().status = s.clone();
            *TOAST_CLOSED.lock().unwrap() = Some((s, std::time::Instant::now()));
        }
    }
    if !TYPING.load(Ordering::Relaxed) {
        static BOUND: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);
        let ctrl = crate::pressed(0x11);
        let now: u16 = if ctrl { (0..crate::favs::BIND_KEYS).filter(|&k| crate::pressed(0x31 + k as u16)).fold(0, |b, k| b | 1 << k) } else { 0 };
        let fresh = now & !BOUND.swap(now, Ordering::Relaxed);
        let open = MENU.lock().unwrap().open;
        if !open && let Some(k) = (0..crate::favs::BIND_KEYS).find(|&k| fresh >> k & 1 == 1) && let Some(i) = crate::favs::BINDS.lock().unwrap()[k] {
            let s = if i >= SUB { tr(SECTIONS[i - SUB].0).to_string() } else { run_action(g, i) };
            log!("menu: Ctrl+{}: {s}", k + 1);
            MENU.lock().unwrap().status = s.clone();
            *TOAST_CLOSED.lock().unwrap() = Some((s, std::time::Instant::now()));
        }
    }
    {
        let mut m = MENU.lock().unwrap();
        let mut edge: Vec<bool> = (0..6).map(|k| now[k] && !m.keys[k]).collect();
        let back_key = press == Some(Key::Move(6));
        if let Some(Key::Move(k)) = press
            && k < 6
        {
            edge[k] = true;
        }
        m.keys = now;
        if edge[0] {
            m.open = !m.open;
            OPEN.store(m.open, Ordering::Relaxed);
            end_search(&mut m);
            KEYS.lock().unwrap().clear();
            if m.open && m.cats[0].is_empty() {
                load_all(&mut m);
            }
            if m.rows.is_empty() {
                m.sel = vec![0];
                rebuild(&mut m);
            }
            if m.open && let Some((_, section, action)) = prompt() {
                *PROMPT.lock().unwrap() = None;
                go_to(&mut m, section, Row::Action(action));
            }
        }
        if !m.open {
            return;
        }
        if m.search.is_some() {
            job = search_key(g, &mut m, press);
        } else {
            let n = m.rows.len().max(1);
            let level = m.sel.len() - 1;
            if edge[1] { m.sel[level] = (m.sel[level] + n - 1) % n }
            if edge[2] { m.sel[level] = (m.sel[level] + 1) % n }
            if let Some(Key::Jump(d)) = press { m.sel[level] = jump(m.sel[level], n, d) }
            if press == Some(Key::Tab) { start_search(&mut m) }
            if press == Some(Key::Fav)
                && let Some((hash, name)) = car_row(&m, m.sel[level])
            {
                let on = crate::favs::flip_car(&mut crate::favs::CARS.lock().unwrap(), hash);
                m.status = format!("{name}: {}", if on { tr("added to Favorites") } else { tr("taken off Favorites") });
                if m.section == Some(FAVORITES) {
                    rebuild(&mut m);
                    let n = m.rows.len();
                    m.sel[level] = m.sel[level].min(n.saturating_sub(1));
                }
            } else if let Some(k @ (Key::Fav | Key::Bind(_))) = press
                && let Some(id) = m.rows.get(m.sel[level]).and_then(item_id)
            {
                m.status = mark_row(id, k);
                if m.section == Some(FAVORITES) {
                    rebuild(&mut m);
                    let n = m.rows.len();
                    m.sel[level] = m.sel[level].min(n.saturating_sub(1));
                }
            }
            if let Some(Key::Tabs(d)) = press {
                switch_tab(&mut m, d);
                return;
            }
            let on_slider = match m.rows.get(m.sel[level]) {
                Some(&Row::Action(i)) if m.at.is_none() && slider(i).is_some() => Some(i),
                _ => None,
            };
            if edge[2 + 1] && let Some(i) = on_slider {
                let g = *g;
                job = Some(Box::new(move || slide_back(&g, i)));
            } else if (edge[2 + 1] || back_key) && level > 0 {
                m.sel.pop();
                if m.pick.take().is_some() || m.cars.take().is_some() || std::mem::take(&mut m.slots) || std::mem::take(&mut m.saved) {
                } else if m.var_group.take().is_some() {
                } else if m.var.take().is_none() && m.path.pop().is_none() && m.at.take().is_none() {
                    m.section = m.section.and_then(parent);
                }
                rebuild(&mut m);
            }
            if (edge[4] || edge[5]) && let Some(r) = m.rows.get(m.sel[level]).cloned() {
                job = activate(g, &mut m, r, edge[4]);
            }
        }
    }
    if let Some(job) = job {
        MENU.lock().unwrap().status = "working...".into();
        let s = job();
        log!("menu: {s}");
        MENU.lock().unwrap().status = s;
    }
    if MONEY_DIRTY.swap(false, Ordering::Relaxed) {
        crate::wallet::refresh(g);
    }
}

fn start_search(m: &mut Menu) {
    m.search = Some(Search { text: String::new(), hits: Vec::new(), sel: 0 });
    TYPING.store(true, Ordering::Relaxed);
}

fn end_search(m: &mut Menu) {
    m.search = None;
    TYPING.store(false, Ordering::Relaxed);
}

fn set_search(m: &mut Menu, text: String) {
    let hits = search_hits(m.index.iter().map(|f| (f.hay.as_str(), f.sec.as_str())), &text);
    m.search = Some(Search { text, hits, sel: 0 });
}

const TAB_NAMES: [&str; TOP] = ["Quick", "Player", "Weapons", "Vehicles", "Character", "People", "World", "Police", "Teleport", "Money", "Story", "Camera", "Menu"];

/// The tab the menu is on: the top section above wherever it is.
fn tab(m: &Menu) -> usize {
    m.section.map_or(0, |k| chain(k)[0])
}

/// Moves to the next (d > 0) or previous tab, wrapping, at that tab's first row.
fn switch_tab(m: &mut Menu, d: i32) {
    let t = (tab(m) as i32 + d).rem_euclid(TOP as i32) as usize;
    go_to(m, Some(t), Row::Search);
}

fn go_to(m: &mut Menu, section: Option<usize>, row: Row) {
    let (section, row) = match (section, row) {
        (None, Row::Section(k)) if k < TOP => (Some(k), Row::Search),
        x => x,
    };
    (m.at, m.var, m.var_group, m.cars, m.pick, m.slots, m.saved) = (None, None, None, None, None, false, false);
    m.path.clear();
    let ch = section.map_or(vec![0], chain);
    m.section = Some(ch[0]);
    rebuild(m);
    m.sel = vec![0];
    let select = |m: &mut Menu, row: &Row| {
        let level = m.sel.len() - 1;
        if let Some(i) = m.rows.iter().position(|r| std::mem::discriminant(r) == std::mem::discriminant(row) && row_key(r) == row_key(row)) {
            m.sel[level] = i;
        }
    };
    for &k in &ch[1..] {
        select(m, &Row::Section(k));
        m.section = Some(k);
        rebuild(m);
        m.sel.push(0);
    }
    select(m, &row);
}

fn search_key(g: &Game, m: &mut Menu, press: Option<Key>) -> Option<Box<dyn FnOnce() -> String>> {
    let s = m.search.as_mut()?;
    let n = s.hits.len().max(1);
    match press? {
        Key::Char(c) if s.text.len() < 40 => {
            let t = format!("{}{c}", s.text);
            set_search(m, t);
        }
        Key::Esc => end_search(m),
        Key::Bksp if s.text.is_empty() => end_search(m),
        Key::Bksp => {
            let mut t = s.text.clone();
            t.pop();
            set_search(m, t);
        }
        Key::Move(1) => s.sel = (s.sel + n - 1) % n,
        Key::Move(2) => s.sel = (s.sel + 1) % n,
        Key::Jump(d) => s.sel = jump(s.sel, n, d),
        Key::Move(k @ (4 | 5)) => {
            let f = m.index.get(*s.hits.get(s.sel)?)?;
            let (section, row) = (f.section, f.row.clone());
            let opens = matches!(row, Row::Section(_) | Row::Action(0..=2 | 7 | 45 | 20 | 21 | 34 | 50 | 65 | 79 | 89));
            if !opens {
                return activate(g, m, row, k == 4);
            }
            end_search(m);
            go_to(m, section, row.clone());
            return activate(g, m, row, k == 4);
        }
        _ => {}
    }
    None
}

fn activate(g: &Game, m: &mut Menu, row: Row, right: bool) -> Option<Box<dyn FnOnce() -> String>> {
    let mut job: Option<Box<dyn FnOnce() -> String>> = None;
    match row {
        Row::Search => start_search(m),
        Row::Action(i) if i < 3 || i == 45 => {
            let i = if i == 45 { 3 } else { i };
            if i == 2 {
                crate::spawn::appearance(g);
            }
            m.at = Some([Kind::Prop, Kind::Building, Kind::Vehicle, Kind::Person][i]);
            m.path.clear();
            m.sel.push(0);
            rebuild(m);
        }
        Row::Section(k) => {
            m.section = Some(k);
            m.sel.push(0);
            rebuild(m);
        }
        Row::Group(t, _) => {
            m.path.push(t);
            m.sel.push(0);
            rebuild(m);
        }
        Row::Leaf(i) => {
            let kind = m.at.unwrap_or(Kind::Prop);
            let e = &m.cats[kind as usize][i];
            let (name, hash, size) = (e.name.clone(), e.hash, e.size);
            if kind == Kind::Person {
                m.status = crate::people::choose(hash, &name);
                return None;
            }
            let variants = if kind == Kind::Vehicle { crate::spawn::unique_variants(g, hash) } else { vec![] };
            if variants.is_empty() {
                let g = *g;
                job = Some(Box::new(move || spawn_entry(&g, kind, &name, hash, size)));
            } else {
                m.var = Some((i, variants));
                m.sel.push(0);
                rebuild(m);
            }
        }
        Row::VarGroup(g, _) => {
            m.var_group = Some(g);
            m.sel.push(0);
            rebuild(m);
        }
        Row::Var(k) => {
            if let Some((i, l)) = m.var.clone() {
                let e = &m.cats[Kind::Vehicle as usize][i];
                let (name, hash, size) = (e.name.clone(), e.hash, e.size);
                let item = k.checked_sub(1).and_then(|j| l.get(j).cloned());
                let g = *g;
                job = Some(Box::new(move || match item {
                    None => spawn_entry(&g, Kind::Vehicle, &name, hash, size),
                    Some((set, item, preset)) => spawn_unique(&g, &name, hash, size, &set, item, preset),
                }));
            }
        }
        Row::Action(i @ (20 | 21 | 34)) => {
            m.cars = Some((i, owned_cars(g)));
            m.sel.push(0);
            rebuild(m);
        }
        Row::Action(i @ (50 | 65 | 79)) => {
            m.pick = Some(match i { 50 => 0, 65 => 1, _ => 2 });
            m.sel.push(0);
            rebuild(m);
        }
        Row::Action(7) => {
            m.slots = true;
            m.sel.push(0);
            rebuild(m);
        }
        Row::Slot(k) => {
            let g = *g;
            job = Some(Box::new(move || crate::positions::activate(&g, k, right)));
        }
        Row::Action(89) => {
            m.saved = true;
            m.sel.push(0);
            rebuild(m);
        }
        Row::FavCar(k) => {
            let hash = crate::favs::CARS.lock().unwrap().get(k).copied().unwrap_or(0);
            match m.cats[Kind::Vehicle as usize].iter().find(|e| e.hash == hash) {
                Some(e) => {
                    let (name, size, g) = (e.name.clone(), e.size, *g);
                    job = Some(Box::new(move || spawn_entry(&g, Kind::Vehicle, &name, hash, size)));
                }
                None => m.status = "this car is not in the vehicle list".into(),
            }
        }
        Row::Saved(k) => {
            let g = *g;
            job = Some(Box::new(move || crate::people::saved_activate(&g, k, right)));
        }
        Row::Pick(w, k) => job = Some(Box::new(move || if w == 0 { crate::character::pick_bond(k) } else { crate::character::pick_temper_for(w - 1, k) })),
        Row::Car(k) => {
            if let Some((what, l)) = m.cars.take()
                && let Some((root, label)) = l.get(k).cloned()
            {
                let g = *g;
                job = Some(Box::new(move || {
                    let Ok(ped) = crate::game::player_ped(&g) else { return "no player".into() };
                    match what {
                        21 => match crate::garage::remove_car(&g, ped, root) { Ok(n) => format!("removed {label} ({n} items)"), Err(e) => format!("remove failed: {e}") },
                        34 => crate::garage::call_car(&g, ped, root).unwrap_or_else(|e| format!("call failed: {e}")),
                        _ => match crate::garage::copy_car(&g, ped, root) { Ok(s) => format!("{label}: {s}"), Err(e) => format!("copy failed: {e}") },
                    }
                }));
                m.sel.pop();
                rebuild(m);
            }
        }
        Row::Action(i @ PROFILE_0..=PROFILE_2) => {
            let g = *g;
            job = Some(Box::new(move || crate::profiles::activate(&g, i - PROFILE_0, right)));
        }
        Row::Action(54) if right => job = Some(Box::new(crate::people::cycle_near)),
        Row::Action(i) if FLY_KEYS.iter().any(|f| f.0 == i) && !crate::toggles::is_on(i - TOGGLE) => {
            let g = *g;
            job = Some(Box::new(move || {
                let s = run_action(&g, i);
                if crate::toggles::is_on(i - TOGGLE) {
                    close_with(FLY_KEYS.iter().find(|f| f.0 == i).map_or("", |f| f.1));
                }
                s
            }));
        }
        Row::Action(47) if right => job = Some(Box::new(crate::people::cycle_squad)),
        Row::Action(i) => {
            let g = *g;
            job = Some(Box::new(move || run_action(&g, i)));
        }
    }
    job
}

const FLY_KEYS: [(usize, &str); 3] = [
    (TOGGLE + 35, "Free camera: WASD move, Space/Ctrl up/down, Shift faster, mouse look"),
    (TOGGLE + 39, "Fly: WASD along the camera, Space up, Ctrl down, Shift faster"),
    (TOGGLE + 23, "Noclip: WASD move, Space/Ctrl up/down, Shift faster"),
];

pub(crate) fn pad_back() {
    let root = {
        let m = MENU.lock().unwrap();
        m.sel.len() <= 1 && m.search.is_none()
    };
    remote(if root { "close" } else { "back" });
}

fn close_with(hint: &'static str) {
    let mut m = MENU.lock().unwrap();
    m.open = false;
    OPEN.store(false, Ordering::Relaxed);
    end_search(&mut m);
    KEYS.lock().unwrap().clear();
    *TOAST_CLOSED.lock().unwrap() = Some((tr(hint).to_string(), std::time::Instant::now()));
}

fn help(m: &Menu, r: &Row) -> &'static str {
    tr(help_en(m, r))
}

fn help_en(m: &Menu, r: &Row) -> &'static str {
    match r {
        Row::Section(k) => SECTIONS[*k].1,
        Row::Action(i) => match *i {
            143 => "Left / Right: the game's own, off, or a black, red, pink, cyan or orange edge (saved)",
            k @ EXTRA.. => MORE_HELP.get(k - EXTRA).copied().unwrap_or(""),
            t if t >= TOGGLE + crate::toggles::CRUISE => crate::toggles::MORE_HELP.get(t - TOGGLE - crate::toggles::CRUISE).copied().unwrap_or(""),
            t @ TOGGLE.. => ["The clip never runs dry", "Never fall over", "Falls do not hurt", "Focus meter always full", "Explosions do not hurt you", "People walking around: Left / Right", "Moving cars: Left / Right; parked cars stay", "Nitrous never runs out", "Retired", "The police leave you alone", "Bullets explode", "The car you drive takes no damage", "Repairs the car you drive every second", "Keeps the car you drive spotless", "Everything moves in slow motion", "The clock stops", "Health comes back quickly", "Nobody reacts to you", "Hits, bumps and blasts do not knock you over", "Bullets do not hurt you", "Fire does not hurt you", "The tank of the car you drive stays full", "Clear sky, held", "Fly through anything: WASD, Space up, Ctrl down, Shift faster", "Weapons out where the game holsters them", "Retired: Reputation > Relationship status", "Keeps the suspect stars you have now", "Holds skip while a cutscene plays", "Presses Skip on the mission failed screen (offered from the third fail)", "First-person camera, on foot and in cars", "Cash on hand has no $20,000 cap", "Your speed in km/h and mph while you drive (menu closed)", "Sprint up to half again as fast", "You turn half see-through", "Drivers around you drive fast and hard", "Fly the camera: mouse turns, WASD, Space up, Ctrl down, Shift faster", "No HUD on screen", "Bullets set people on fire (the game's own cheat)", "Your punches and kicks send people flying", "Real flight: WASD along the camera, Space up, Ctrl down, Shift faster; no key hovers", "People within 40 m arm up and fight each other; off calms them", "Story characters around you can be killed (missions may break); off protects them again"].get(t - TOGGLE).copied().unwrap_or(""),
            2 => "Pick any vehicle by name",
            10 => "Sit in the vehicle you spawned last",
            3 => "Brings the closest car to you",
            22 => "The car you sit in becomes your active car",
            34 => "Delivers one of your garage cars to you",
            20 => "Duplicates an owned car into a free garage spot",
            21 => "Deletes an owned car for good",
            32 if TRACKED.load(Ordering::Relaxed) => "This car has an advanced tracker: remove it",
            32 => "Removes a tracker from the car you are in",
            19 => "A random look for the car you are in",
            33 => "Every part slot filled (a random part in each), new paint",
            90 => "Puts back the clothes Take off all clothes took off",
            12 => "Dirt colour of the last spawned vehicle: Left / Right",
            26 => "Nothing can hurt you",
            7 => "10 slots: Enter saves an empty one or takes you to a saved one; Right saves over it",
            5 => "50 m the way you face",
            6 => "Straight up 20 m",
            9 => "Jump to the waypoint you set on the map (your car comes along)",
            53 => "Jump to the end of the mission's GPS route",
            62 => "Skips the current mission stage, as the game's own skip",
            54 => "Right: next action; Enter: everyone within 30 m",
            55 => "Left / Right: people, vehicles, loot (guns, ammo, cash, drugs) or all: police blue, hostile red, dead grey",
            56 => "How far ESP looks: Left / Right",
            30 => "Repairs the car you are in or next to",
            36 => "Puts the car back on its wheels",
            37 => "A big push forward",
            38 => "Fills the tank",
            39 => "Every dirt layer maxed: dirt, mud, inside, wet",
            40 => "Locks or unlocks the car you are in or next to",
            41 => "Left / Right: weather; Game hands it back",
            42 => "Where the menu sits on screen: Left / Right",
            80 => "Every toggle off, picks to defaults, Natural reputation, guards gone; saved positions and cars stay",
            43 => "Noclip and fly speed: Left / Right",
            67 => "Starts or stops the engine of the car you are in",
            68 => "Headlights: game, always on, always off",
            69 => "Opens every door, hood and trunk, or shuts them",
            70 => "Both indicators blinking",
            71 => "Your active car, parked in front of you",
            73 => "Everyone within 50 m dies; not you, your bodyguards or story characters",
            94 => "Your car takes no damage and repairs itself; the police ignore you",
            95 => "A riot around you, explosive bullets, no reload",
            96 => "Turns off everything Drive and Chaos turn on",
            97 => "Hold the act key and press 1, 2 or 3 for Drive, Chaos or Calm, menu open or closed",
            74 => "Explosions at the map waypoint (at least 150 m away)",
            75 => "Removes cars and people around you (not yours); again for more",
            76 => "Play the other lead; not in missions, cutscenes or a car",
            77 => "Take over the closest person (10 m); save only as yourself",
            78 => "Back into your own character",
            81 | 82 => "Become her, dressed, beside you; Back to yourself returns and removes her",
            72 => "The car you are in drives you to the map waypoint; again to take over",
            44 => "Spawns Count of the chosen person around you",
            63 => "Count of the chosen person, armed, attack you from ~50 m (law models won't: a local is used)",
            64 => "Left / Right: who spawns and bodyguards are (chosen at once)",
            45 => "Pick who Spawn person and Bodyguards make",
            46 => "How many Spawn person makes: Left / Right",
            66 => "How many bodyguards the Bodyguards row brings: Left / Right",
            47 => "Right: chosen person / Mandy & Vicki; Enter: the armed guards (count on the next row)",
            57 => "Next outfit: the last spawned person (10 m), else whoever is within 3 m",
            58 => "One piece off: the last spawned (10 m), else whoever is within 3 m",
            59 => "Puts back what came off (same person rule)",
            60 => "All your clothes off, or all back on",
            61 => "All clothes off the bodyguards (also new ones), or back on",
            48 => "Sends the bodyguards away",
            49 => "A full set of guns, ammo full",
            50 => "Jason & Lucia: pick a status, held until Natural",
            65 => "Jason's Criminal Profile (whoever you play): pick one, held until Natural",
            79 => "Lucia's Criminal Profile (whoever you play): pick one, held until Natural",
            51 => "Puts a vest on if you have none and fills it",
            52 => "How the law knows you (suspect stars): Left / Right",
            31 => "Morning, noon, evening, midnight: Left / Right",
            29 => "Full health",
            13 => "Tops your wallet up to $20,000, or adds $1,000,000 with No wallet limit on",
            35 => "Tops the bank account up to the game's $400,000 limit",
            85 => "Cash on hand of the two character slots, then the shared bank (Enter reads again)",
            86 => "Removes every dollar in the bank account; press twice",
            87 => "As many stars as the game allows right now",
            88 => "The closest person (10 m) again, same model and outfit, 3 m in front of you",
            91 => "Stops Palmline and unloads it from the game; press twice",
            92 => "Enter: the next F-key for opening and closing the menu (saved)",
            93 => "Enter: the next F-key for doing what a prompt offers (saved)",
            99 => "Left / Right: buttons held together flip first person (saved); each still does its own thing in the game",
            98 => "Menu language: Left / Right (saved). Translations are made by players: see the project page",
            89 => "10 slots: Enter spawns a saved person (empty: saves the closest); Right saves over it",
            _ => "",
        },
        Row::Search => "Enter, or Tab on any page: type to find any row",
        Row::Slot(_) => "Enter: go there (empty: save here); Right: save here over it (your car comes along)",
        Row::FavCar(_) => "Enter: spawn this car (no tracker, no alarm); F: take it off Favorites",
        Row::Saved(_) => "Enter: spawn this person 3 m ahead (empty: save the closest); Right: save the closest over it",
        Row::Pick(_, 0) => "The game decides again: what it had is put back",
        Row::Pick(..) => "Forced now and put back whenever it drifts (saved)",
        _ if m.at.is_some() => "",
        _ => "",
    }
}

#[derive(Hash)]
enum Tail {
    None,
    Toggle(bool),
    More(Option<usize>),
    Field(bool),
    Slider(String, Option<usize>, usize),
}

fn row_view(l: String) -> (String, Tail) {
    if let Some(t) = l.strip_suffix(": on") {
        return (t.into(), Tail::Toggle(true));
    }
    if let Some(t) = l.strip_suffix(": off") {
        return (t.into(), Tail::Toggle(false));
    }
    if let Some((t, rest)) = l.split_once("  \u{25b8}") {
        let n = rest.trim().trim_start_matches('(').trim_end_matches(')').parse().ok();
        return (t.into(), Tail::More(n));
    }
    (l, Tail::None)
}

static TOAST: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

// Palmline palette ("Vice City"): pink header, light panel, white rows, teal for "on".
// The menu's own chrome is the plum look drawn in `paint`; a theme only sets the accent (header).
const HEADER: u32 = 0xd4537e;
/// Menu colours: name, header, panel, footer, accent. The first is Palmline's own pink.
pub(crate) const THEMES: [(&str, [u32; 4]); 6] = [
    ("Plum", [0xc9528c, 0x1f1729, 0x442d53, 0xffb060]),
    ("Pink", [HEADER, PANEL, FOOT, TEAL]),
    ("Blue", [0x2f6fd6, 0xeaf1fb, 0xc5d8f6, 0xe0861a]),
    ("Purple", [0x7a4fd1, 0xf1ecfb, 0xdccdf5, 0x1d9e75]),
    ("Green", [0x2e9b5f, 0xeaf7ef, 0xc8ecd6, 0xd4537e]),
    ("Grey", [0x3b3b46, 0xededf1, 0xc9cad3, 0x1d9e75]),
];
pub(crate) static THEME: AtomicUsize = AtomicUsize::new(0);
/// Menu sizes: name and scale. Normal (1.0) is the default.
pub(crate) const SIZES: [(&str, f32); 4] = [("Small", 0.85), ("Normal", 1.0), ("Large", 1.15), ("Larger", 1.3)];
pub(crate) static SIZE: AtomicUsize = AtomicUsize::new(1);
fn theme() -> [u32; 4] {
    THEMES[THEME.load(Ordering::Relaxed) % THEMES.len()].1
}
fn header() -> u32 {
    theme()[0]
}
fn accent() -> u32 {
    theme()[3]
}
fn size_scale() -> f32 {
    SIZES[SIZE.load(Ordering::Relaxed) % SIZES.len()].1
}

const PANEL: u32 = 0xfbeaf0;
#[allow(dead_code)]
const ROW: u32 = 0xffffff;
#[allow(dead_code)]
const INK: u32 = 0x4b1528;
const DIM: u32 = 0x8a5a6e;
const TEAL: u32 = 0x1d9e75;
#[allow(dead_code)]
const ON_INK: u32 = 0x0f6e56;
const OFF_INK: u32 = 0x993556;
const FOOT: u32 = 0xf4c0d1;
#[allow(dead_code)]
const FOOT_INK: u32 = 0x72243e;
const NIGHT: u32 = 0x2a0e1c;
type Frame = (i32, i32, Vec<u32>);

/// A fingerprint of everything one menu frame shows, at one window height.
fn view_key(view: &impl std::hash::Hash, client_h: i32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (view, client_h).hash(&mut h);
    h.finish()
}

/// The last menu frame drawn and what it showed: drawing it again gives the same pixels.
#[derive(Default)]
struct FrameCache {
    key: u64,
    frame: Option<Frame>,
}

impl FrameCache {
    fn get(&mut self, key: u64, draw: impl FnOnce() -> Option<Frame>) -> Option<Frame> {
        if self.key != key || self.frame.is_none() {
            self.frame = draw();
            self.key = key;
        }
        self.frame.clone()
    }
}

/// What one menu frame shows, read from the menu in one go.
type View = (String, Vec<(bool, String, Tail, bool)>, usize, usize, usize, usize, String, &'static str, i32, usize);

fn render(client_h: i32) -> Option<Frame> {
    let v = view(&MENU.lock().unwrap());
    render_view(v, client_h)
}

fn view(m: &Menu) -> View {
    {
        let cur_tab = tab(m);
        let (title, lines, sel, total, first, win, status, hint, foot_keys) = {
            let glow = |r: &Row| matches!(r, Row::Action(32)) && TRACKED.load(Ordering::Relaxed);
            let line = |r: &Row, is_sel: bool| match r {
                Row::Search => (is_sel, String::new(), Tail::Field(false), false),
                &Row::Action(i) if let Some((at, n)) = slider(i) => {
                    let l = row_label(&m, r);
                    let (name, value) = l.rsplit_once(": ").map_or((l.clone(), String::new()), |(a, b)| (a.to_string(), b.to_string()));
                    (is_sel, name, Tail::Slider(value, at, n), false)
                }
                _ => {
                    let (l, t) = row_view(row_label(&m, r));
                    (is_sel, l, t, glow(r))
                }
            };
            if let Some(s) = &m.search {
                let win = ROWS - 1;
                let first = s.sel.saturating_sub(win / 2).min(s.hits.len().saturating_sub(win));
                let mut lines = vec![(false, s.text.clone(), Tail::Field(true), false)];
                lines.extend(s.hits.iter().enumerate().skip(first).take(win).filter_map(|(i, &h)| {
                    let f = m.index.get(h)?;
                    let (sel, l, t, g) = line(&f.row, i == s.sel);
                    Some((sel, format!("{l}  \u{00b7} {}", section_name(f.section)), t, g))
                }));
                if s.hits.is_empty() && !s.text.trim().is_empty() {
                    lines.push((false, tr("Nothing matches. Try wanted, car, teleport").into(), Tail::None, false));
                }
                let hint = s.hits.get(s.sel).and_then(|&h| m.index.get(h)).map_or("", |f| help(&m, &f.row));
                let hint = if s.text.is_empty() { tr("Type a few letters: wanted, god, car, teleport, cash") } else { hint };
                (tr("Search").to_string(), lines, s.sel, s.hits.len(), first, win, m.status.clone(), hint, 0)
            } else {
                let sel = *m.sel.last().unwrap_or(&0);
                let first = sel.saturating_sub(ROWS / 2).min(m.rows.len().saturating_sub(ROWS));
                let lines: Vec<(bool, String, Tail, bool)> = m.rows.iter().enumerate().skip(first).take(ROWS).map(|(i, r)| line(r, i == sel)).collect();
                let title = match (m.at, m.section) {
                    _ if m.slots => tr(ROOT[7]).to_string(),
                    _ if m.saved => tr(ROOT[89]).to_string(),
                    _ if m.pick.is_some() => match m.pick.unwrap_or(0) % 3 { 0 => tr(ROOT[50]).to_string(), w => format!("{}: {}", tr("Criminal status"), ["Jason", "Lucia"][w - 1]) },
                    (Some(k), _) => std::iter::once(tr(ROOT[k as usize]).to_string()).chain(m.path.iter().cloned()).collect::<Vec<_>>().join("  /  "),
                    (None, Some(k)) => chain(k).iter().map(|&j| tr(SECTIONS[j].0)).collect::<Vec<_>>().join("  /  "),
                    _ => tr("Main menu").to_string(),
                };
                let hint = m.rows.get(sel).map_or("", |r| help(&m, r));
                let keys = if matches!(m.rows.get(sel), Some(&Row::Action(i)) if m.at.is_none() && slider(i).is_some()) { 2 } else { 1 };
                (title, lines, sel, m.rows.len(), first, ROWS, m.status.clone(), hint, keys)
            }
        };
        (title, lines, sel, total, first, win, status, hint, foot_keys, cur_tab)
    }
}

fn render_view(v: View, client_h: i32) -> Option<Frame> {
    {
        let (title, lines, sel, total, first, win, status, hint, foot_keys, cur_tab) = v;
        let toast = {
            let mut t = TOAST.lock().unwrap();
            if t.as_ref().is_none_or(|(s, _)| *s != status) {
                *t = Some((status.clone(), std::time::Instant::now()));
            }
            t.as_ref().filter(|(s, at)| !s.is_empty() && (s == "working..." || at.elapsed().as_secs() < 4)).map(|(s, _)| s.clone())
        };
        let shown = ((&title, &lines, sel, total, first, win, &status, hint, foot_keys, &toast, cur_tab), (KEY_OPEN.load(Ordering::Relaxed), crate::padmenu::active(), crate::lang::code(), crate::perf::status(), THEME.load(Ordering::Relaxed), SIZE.load(Ordering::Relaxed)));
        static CACHE: Mutex<FrameCache> = Mutex::new(FrameCache { key: 0, frame: None });
        CACHE.lock().unwrap().get(view_key(&shown, client_h), || paint(client_h, title, lines, sel, total, first, win, hint, foot_keys, toast, cur_tab))
    }
}

// The two-pane look (dark plum chrome, the sections down the left, the rows on the right under a
// sunset hairline) follows CptnTrainer by CptnMath (https://github.com/CptnMathh/CptnTrainer).
// Drawn here from scratch with Palmline's own GDI code; no CptnTrainer code is used.
const C_OUTER: u32 = 0x181221;
const C_PANE: u32 = 0x1f1729;
const C_SEL: u32 = 0x442d53;
const C_LINE: u32 = 0x2d2334;
const C_BUTTON: u32 = 0x362543;
const C_TEXT: u32 = 0xfceef4;
const C_SOFT: u32 = 0xb696ae;
const C_FAINT: u32 = 0x78607c;
const C_TRACK: u32 = 0x342540;
const C_KNOB: u32 = 0x745c76;
const C_PILL: u32 = 0x3c2b48;
const C_HINT: u32 = 0xffb060;
const C_SUNSET: u32 = 0xff7a59;
const C_VIOLET: u32 = 0x8140cc;
// Layout at 1080p, scaled like the rest.
const C_SIDE: i32 = 214;
const C_CONTENT: i32 = 486;
const C_HEAD: i32 = 58;
const C_ROW: i32 = 36;
const C_TAB: i32 = 39;
const C_HINT_LINES: i32 = 3;
/// The sections' icons (Segoe MDL2 Assets, which every Windows 10 and 11 has), in TAB_NAMES order.
const TAB_ICONS: [char; TOP] = ['\u{E945}', '\u{E77B}', '\u{E7C1}', '\u{E804}', '\u{E771}', '\u{E716}', '\u{E774}', '\u{EA18}', '\u{E707}', '\u{E8C7}', '\u{E736}', '\u{E722}', '\u{E713}'];

#[allow(clippy::too_many_arguments)]
fn paint(client_h: i32, title: String, lines: Vec<(bool, String, Tail, bool)>, sel: usize, total: usize, first: usize, win: usize, hint: &str, foot_keys: i32, toast: Option<String>, cur_tab: usize) -> Option<Frame> {
    unsafe {
        let k = (client_h as f32 / 1080.0).clamp(0.7, 2.5) * size_scale();
        let s = |v: i32| (v as f32 * k).round() as i32;
        let (side, rh, head) = (s(C_SIDE), s(C_ROW), s(C_HEAD));
        let w = side + s(C_CONTENT);
        let list_top = head + s(3) + s(6);
        let list_h = rh * win.max(1) as i32;
        let arrows_top = list_top + list_h;
        let sep = arrows_top + s(22);
        let hint_top = sep + s(8);
        let foot_top = hint_top + s(22) * C_HINT_LINES + s(6);
        let panel_h = (foot_top + s(62)).max(head + s(C_TAB) * TOP as i32 + s(48));
        let (gap, toast_h) = (s(10), s(46));
        let hh = panel_h + gap + toast_h;

        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -hh;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let old_bmp = SelectObject(dc, bmp);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * hh) as usize);
        let rect = |l: i32, t: i32, r: i32, b: i32| RECT { left: l, top: t, right: r, bottom: b };
        let mix = |c: u32, c2: u32, f: f32| {
            let m = |sh: u32| {
                let (a, b) = ((c >> sh) & 0xff, (c2 >> sh) & 0xff);
                ((a as f32 + (b as f32 - a as f32) * f).round() as u32) << sh
            };
            m(16) | m(8) | m(0)
        };
        let fill = |px: &mut [u32], r: &RECT, c: u32| {
            for y in r.top.max(0)..r.bottom.min(hh) {
                for x in r.left.max(0)..r.right.min(w) {
                    px[(y * w + x) as usize] = c;
                }
            }
        };
        fill(px, &rect(0, 0, side, panel_h), C_OUTER);
        fill(px, &rect(side, 0, w, panel_h), C_PANE);
        fill(px, &rect(side, 0, side + s(1).max(1), panel_h), C_LINE);
        // The hairline under the title: sunset, the theme's colour, violet.
        let (hl, hr) = (side + s(14), w - s(14));
        for x in hl..hr {
            let f = (x - hl) as f32 / (hr - hl).max(1) as f32;
            let c = if f < 0.5 { mix(C_SUNSET, header(), f * 2.0) } else { mix(header(), C_VIOLET, f * 2.0 - 1.0) };
            fill(px, &rect(x, head, x + 1, head + s(3).max(2)), c);
        }
        fill(px, &rect(side + s(14), sep, w - s(14), sep + s(1).max(1)), C_LINE);
        if toast.is_some() {
            let rt = rect(0, panel_h + gap, w, hh);
            fill(px, &rt, C_PANE);
            fill(px, &rect(0, panel_h + gap, s(5), hh), header());
        }

        let bgr = |c: u32| ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff);
        let font = |size: i32, weight: i32, face: &'static str| {
            let face = if face == "Segoe UI" { crate::lang::font(face) } else { face };
            CreateFontW(-s(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide(face).as_ptr())
        };
        let f_brand = font(21, 700, "Segoe UI");
        let f_title = font(19, 700, "Segoe UI");
        let f_row = font(19, 400, "Segoe UI");
        let f_tab = font(19, 400, "Segoe UI");
        let f_small = font(14, 600, "Segoe UI");
        let f_hint = font(17, 400, "Segoe UI");
        let f_icon = font(18, 400, "Segoe MDL2 Assets");
        let f_chev = font(24, 400, "Segoe UI");
        let f_credit = font(12, 400, "Segoe UI");
        SetBkMode(dc, TRANSPARENT as i32);
        let text = |s_: &str, mut r: RECT, col: u32, f: HFONT, fmt: u32| {
            let t = wide(s_);
            SelectObject(dc, f);
            SetTextColor(dc, bgr(col));
            DrawTextW(dc, t.as_ptr(), (t.len() - 1) as i32, &mut r, fmt | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        };
        let rounded = |r: RECT, radius: i32, inside: u32, edge: Option<u32>| {
            let br = CreateSolidBrush(bgr(inside));
            let pen = match edge {
                Some(c) => CreatePen(PS_SOLID, s(1).max(1), bgr(c)),
                None => CreatePen(PS_NULL, 0, 0),
            };
            let (ob, op) = (SelectObject(dc, br), SelectObject(dc, pen));
            RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
            SelectObject(dc, ob);
            SelectObject(dc, op);
            DeleteObject(br);
            DeleteObject(pen);
        };

        // Left: the name, then every section; the one shown is lit, with a sunset mark.
        let sp = s(16);
        text(crate::brand::NAME, rect(sp, 0, side - s(60), head), C_TEXT, f_brand, DT_LEFT);
        text(concat!("v", env!("CARGO_PKG_VERSION")), rect(side - s(70), 0, side - sp, head), C_SOFT, f_small, DT_RIGHT);
        for (t, name) in TAB_NAMES.iter().enumerate() {
            let y = head + s(4) + s(C_TAB) * t as i32;
            let r = rect(s(8), y + s(2), side - s(10), y + s(C_TAB) - s(2));
            let on = t == cur_tab;
            if on {
                rounded(r, s(6), C_SEL, None);
                rounded(rect(s(8), y + s(9), s(11), y + s(C_TAB) - s(9)), s(1), C_SUNSET, None);
            }
            let ink = if on { C_TEXT } else { C_SOFT };
            text(&TAB_ICONS[t].to_string(), rect(s(18), y, s(44), y + s(C_TAB)), ink, f_icon, DT_CENTER);
            text(tr(*name), rect(s(52), y, side - s(14), y + s(C_TAB)), ink, f_tab, DT_LEFT);
        }
        let (lk, rk) = if crate::padmenu::active() { ("LB", "RB") } else { ("Q", "E") };
        text(&format!("{lk}  \u{2039}  \u{203a}  {rk}"), rect(sp, panel_h - s(40), side - sp, panel_h - s(12)), C_FAINT, f_small, DT_LEFT);

        // Right: back button, title and place, the rows.
        let cl = side + s(14);
        let cr = w - s(14);
        let bt = (head - s(28)) / 2;
        rounded(rect(cl, bt, cl + s(28), bt + s(28)), s(6), C_BUTTON, None);
        text("\u{2039}", rect(cl, bt - s(2), cl + s(28), bt + s(26)), C_TEXT, f_chev, DT_CENTER);
        text(&title.to_uppercase(), rect(cl + s(40), 0, cr - s(80), head), C_TEXT, f_title, DT_LEFT);
        text(&format!("{} / {}", (sel + 1).min(total), total), rect(cr - s(90), 0, cr, head), C_SOFT, f_hint, DT_RIGHT);
        for (i, (is_sel, l, tail, glow)) in lines.iter().enumerate() {
            let y = list_top + rh * i as i32;
            let row = rect(cl - s(4), y + s(1), cr + s(4), y + rh - s(1));
            if let Tail::Field(typing) = tail {
                let active = *typing || *is_sel;
                rounded(row, rh / 2, if active { C_SEL } else { C_PILL }, active.then_some(header()));
                let (cx, cy, rr) = (row.left + s(20), y + rh / 2 - s(1), s(6));
                let ring = CreatePen(PS_SOLID, s(2), bgr(if active { C_TEXT } else { C_SOFT }));
                let op = SelectObject(dc, ring);
                let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
                Ellipse(dc, cx - rr, cy - rr, cx + rr, cy + rr);
                MoveToEx(dc, cx + rr * 7 / 10, cy + rr * 7 / 10, std::ptr::null_mut());
                LineTo(dc, cx + rr * 7 / 10 + s(5), cy + rr * 7 / 10 + s(5));
                SelectObject(dc, ob);
                SelectObject(dc, op);
                DeleteObject(ring);
                let tx = row.left + s(38);
                if *typing {
                    text(&format!("{l}|"), rect(tx, y, row.right - s(12), y + rh), C_TEXT, f_row, DT_LEFT);
                } else {
                    text(tr("type to find anything, e.g. wanted"), rect(tx, y, row.right - s(56), y + rh), C_FAINT, f_hint, DT_LEFT);
                    text("Tab", rect(row.right - s(52), y, row.right - s(14), y + rh), if active { C_TEXT } else { C_FAINT }, f_small, DT_RIGHT);
                }
                continue;
            }
            if *is_sel {
                rounded(row, s(6), C_SEL, None);
            } else if *glow {
                rounded(row, s(6), C_PILL, None);
            }
            let right = cr - s(6);
            let mut label_end = right;
            match tail {
                Tail::Toggle(on) => {
                    let (tw, th) = (s(36), s(18));
                    let (l, t) = (right - tw, y + (rh - th) / 2);
                    rounded(rect(l, t, l + tw, t + th), th / 2, if *on { header() } else { C_TRACK }, None);
                    let kr = th / 2 - s(3);
                    let kx = if *on { l + tw - th / 2 } else { l + th / 2 };
                    let br = CreateSolidBrush(bgr(if *on { C_TEXT } else { C_KNOB }));
                    let pen = CreatePen(PS_NULL, 0, 0);
                    let (ob, op) = (SelectObject(dc, br), SelectObject(dc, pen));
                    Ellipse(dc, kx - kr, t + th / 2 - kr, kx + kr + 1, t + th / 2 + kr + 1);
                    SelectObject(dc, ob);
                    SelectObject(dc, op);
                    DeleteObject(br);
                    DeleteObject(pen);
                    let lw = s(34);
                    text(if *on { tr("ON") } else { tr("OFF") }, rect(l - s(8) - lw, y, l - s(8), y + rh), if *on { C_TEXT } else { C_FAINT }, f_small, DT_RIGHT);
                    label_end = l - s(14) - lw;
                }
                Tail::More(n) => {
                    text("\u{203a}", rect(right - s(16), y - s(2), right, y + rh - s(2)), C_SOFT, f_chev, DT_RIGHT);
                    if let Some(n) = n {
                        let t = n.to_string();
                        let pw_ = s(14) + s(9) * t.len() as i32;
                        let pr = rect(right - s(24) - pw_, y + (rh - s(22)) / 2, right - s(24), y + (rh + s(22)) / 2);
                        rounded(pr, s(11), C_PILL, None);
                        text(&t, pr, C_SOFT, f_small, DT_CENTER);
                        label_end = pr.left - s(8);
                    } else {
                        label_end = right - s(24);
                    }
                }
                Tail::Slider(v, at, n) => {
                    let bx = right - s(SLIDER_VALUE) - s(8) - s(SLIDER_BAR);
                    let step = s(SLIDER_BAR) as f32 / *n as f32;
                    for j in 0..*n {
                        let x0 = bx + (step * j as f32).round() as i32;
                        let x1 = (bx + (step * (j + 1) as f32).round() as i32 - s(2)).max(x0 + 1);
                        let cur = *at == Some(j);
                        let hgt = if cur { s(14) } else { s(6) };
                        fill(px, &rect(x0, y + (rh - hgt) / 2, x1, y + (rh + hgt) / 2), if cur { if *is_sel { C_SUNSET } else { header() } } else { C_TRACK });
                    }
                    let vr = rect(right - s(SLIDER_VALUE), y, right, y + rh);
                    if *is_sel {
                        text(&format!("\u{2039} {v} \u{203a}"), vr, C_TEXT, f_small, DT_RIGHT);
                    } else {
                        text(v, vr, C_SOFT, f_small, DT_RIGHT);
                    }
                    label_end = bx - s(10);
                }
                Tail::None | Tail::Field(_) => {}
            }
            text(l, rect(cl + s(8), y, label_end, y + rh), if *is_sel || *glow { C_TEXT } else { mix(C_TEXT, C_SOFT, 0.35) }, f_row, DT_LEFT);
        }
        if total > win {
            let mid = (cl + cr) / 2;
            text("\u{25b2}", rect(mid - s(40), arrows_top, mid - s(4), arrows_top + s(22)), if first > 0 { C_TEXT } else { C_FAINT }, f_small, DT_CENTER);
            text("\u{25bc}", rect(mid + s(4), arrows_top, mid + s(40), arrows_top + s(22)), if first + win < total { C_TEXT } else { C_FAINT }, f_small, DT_CENTER);
        }
        if !hint.is_empty() {
            let t = wide(hint);
            let mut r = rect(cl, hint_top, cr, hint_top + s(22) * C_HINT_LINES);
            SelectObject(dc, f_hint);
            SetTextColor(dc, bgr(C_HINT));
            DrawTextW(dc, t.as_ptr(), (t.len() - 1) as i32, &mut r, DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
        let close = key_name(KEY_OPEN.load(Ordering::Relaxed));
        let keys = match foot_keys {
            1 | 2 if crate::padmenu::active() => format!("\u{2191}\u{2193} {}   \u{2190}\u{2192} {}   A {}   B {}   Y {}   RB + \u{2190} {}", tr("Move"), tr("Change"), tr("Select"), tr("Back"), tr("Search"), tr("Close")),
            2 => format!("\u{2191}\u{2193} {}   \u{2190}\u{2192} {}   Bksp {}   Tab {}   {close} {}", tr("Move"), tr("Change"), tr("Back"), tr("Search"), tr("Close")),
            1 => format!("\u{2191}\u{2193} {}   \u{2192} {}   \u{2190} {}   Tab {}   {close} {}", tr("Move"), tr("Select"), tr("Back"), tr("Search"), tr("Close")),
            _ => format!("{}   \u{2191}\u{2193} {}   Enter {}   Esc {}", tr("Type to search"), tr("Move"), tr("Run"), tr("Cancel")),
        };
        text(&crate::perf::status(), rect(cl, foot_top, cr, foot_top + s(18)), C_FAINT, f_small, DT_LEFT);
        text(&keys, rect(cl, foot_top + s(18), cr, foot_top + s(38)), C_FAINT, f_small, DT_LEFT);
        // The credits the licence asks for, always on screen.
        text(&format!("{} \u{00b7} look after CptnTrainer by CptnMath", crate::brand::CREDIT), rect(cl, foot_top + s(40), cr, foot_top + s(58)), C_FAINT, f_credit, DT_LEFT);
        if let Some(t) = &toast {
            text(t, rect(s(20), panel_h + gap, w - s(20), hh), C_TEXT, f_row, DT_LEFT);
        }
        GdiFlush();
        for f in [f_brand, f_title, f_row, f_tab, f_small, f_hint, f_icon, f_chev, f_credit] {
            DeleteObject(f);
        }

        // Alpha: the panel with rounded corners, the toast under it; the rest clear.
        let corner = |x: i32, y: i32, l: i32, t: i32, r: i32, b: i32, rad: i32| -> bool {
            let cx = if x < l + rad { l + rad } else if x >= r - rad { r - rad - 1 } else { return true };
            let cy = if y < t + rad { t + rad } else if y >= b - rad { b - rad - 1 } else { return true };
            let (dx, dy) = (x - cx, y - cy);
            dx * dx + dy * dy <= rad * rad
        };
        let rad = s(12);
        for y in 0..hh {
            for x in 0..w {
                let a: u32 = if y < panel_h {
                    if corner(x, y, 0, 0, w, panel_h, rad) { 250 } else { 0 }
                } else if toast.is_some() && y >= panel_h + gap {
                    if corner(x, y, 0, panel_h + gap, w, hh, s(8)) { 245 } else { 0 }
                } else {
                    0
                };
                let p = &mut px[(y * w + x) as usize];
                let m = |sh: u32| (((*p >> sh) & 0xff) * a / 255) << sh;
                *p = (a << 24) | m(16) | m(8) | m(0);
            }
        }

        let out = px.to_vec();
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        Some((w, hh, out))
    }
}

const SLIDER_VALUE: i32 = 118;
const SLIDER_BAR: i32 = 64;

fn render_prompt(client_h: i32, text: &str, keys: bool) -> Option<(i32, i32, Vec<u32>)> {
    unsafe {
        let k = (client_h as f32 / 1080.0).clamp(0.7, 2.5);
        let s = |v: i32| (v as f32 * k).round() as i32;
        let (w, h) = (s(if keys { 470 } else { 380 }), s(52));
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let old = SelectObject(dc, bmp);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                px[(y * w + x) as usize] = if x < s(5) { header() } else { theme()[1] };
            }
        }
        let badges = [(RECT { left: w - s(206), top: s(14), right: w - s(170), bottom: h - s(14) }, key_name(KEY_ACT.load(Ordering::Relaxed)), tr("do it")), (RECT { left: w - s(104), top: s(14), right: w - s(68), bottom: h - s(14) }, key_name(KEY_OPEN.load(Ordering::Relaxed)), tr("menu"))];
        if keys {
            let br = CreateSolidBrush(0x00f4_f4f4);
            let pen = CreatePen(PS_NULL, 0, 0);
            let (ob, op) = (SelectObject(dc, br), SelectObject(dc, pen));
            for (b, ..) in &badges {
                RoundRect(dc, b.left, b.top, b.right, b.bottom, s(8), s(8));
            }
            SelectObject(dc, ob);
            SelectObject(dc, op);
            DeleteObject(br);
            DeleteObject(pen);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        let font = |size: i32, weight: i32| CreateFontW(-s(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, wide(crate::lang::font("Segoe UI")).as_ptr());
        let (fk, ft) = (font(16, 800), font(18, 600));
        let draw_text = |t: &str, mut r: RECT, col: u32, f: HFONT, fmt: u32| {
            let t = wide(t);
            SelectObject(dc, f);
            SetTextColor(dc, col);
            DrawTextW(dc, t.as_ptr(), (t.len() - 1) as i32, &mut r, fmt | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        };
        let fs = font(14, 600);
        if keys {
            for (b, key, what) in &badges {
                draw_text(key, *b, 0x007e_53d4, fk, DT_CENTER);
                draw_text(what, RECT { left: b.right + s(6), top: 0, right: b.right + s(64), bottom: h }, 0x006e_5a8a, fs, DT_LEFT);
            }
        }
        draw_text(text, RECT { left: s(22), top: 0, right: if keys { w - s(214) } else { w - s(14) }, bottom: h }, 0x0028_154b, ft, DT_LEFT);
        GdiFlush();
        DeleteObject(fk);
        DeleteObject(ft);
        DeleteObject(fs);
        for y in 0..h {
            for x in 0..w {
                let p = &mut px[(y * w + x) as usize];
                let a: u32 = if x < s(5) { 255 } else { 240 };
                let m = |sh: u32| (((*p >> sh) & 0xff) * a / 255) << sh;
                *p = (a << 24) | m(16) | m(8) | m(0);
            }
        }
        let out = px.to_vec();
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        Some((w, h, out))
    }
}

fn dial_colour(f: f32) -> u32 {
    let stops = [(0.0, accent()), (0.4, theme()[2]), (0.7, header()), (1.0, OFF_INK)];
    let k = stops.windows(2).position(|w| f <= w[1].0).unwrap_or(2);
    let ((f0, a), (f1, b)) = (stops[k], stops[k + 1]);
    let t = ((f - f0) / (f1 - f0)).clamp(0.0, 1.0);
    let ch = |sh: u32| (((a >> sh) & 0xff) as f32 + (((b >> sh) & 0xff) as f32 - ((a >> sh) & 0xff) as f32) * t) as u32 & 0xff;
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

fn render_gauge(client_h: i32, speed: f32, top: f32) -> Option<(i32, i32, Vec<u32>)> {
    static NEEDLE: Mutex<f32> = Mutex::new(0.0);
    let shown = {
        let mut n = NEEDLE.lock().unwrap();
        *n += (speed.clamp(0.0, top) - *n) * 0.3;
        *n
    };
    let k = (client_h as f32 / 1080.0).clamp(0.7, 2.5);
    let s = |v: f32| v * k;
    let w = s(230.0).round() as i32;
    let (cx, cy, r0) = (w as f32 / 2.0, w as f32 / 2.0, w as f32 / 2.0 - 1.0);
    let step = if top <= 260.0 { 20.0 } else { 40.0 };
    let ang = |f: f32| (225.0 - 270.0 * f).to_radians();
    let at = |f: f32, r: f32| (cx + r * ang(f).cos(), cy - r * ang(f).sin());
    let mut cover = vec![0u32; (w * w) as usize];
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -w;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00ff_ffff);
        let font = |size: f32, weight: i32| CreateFontW(-(s(size).round() as i32), 0, 0, 0, weight, 0, 0, 0, 0, 0, 0, ANTIALIASED_QUALITY as u32, 0, wide("Segoe UI").as_ptr());
        let (big, small) = (font(46.0, 800), font(13.0, 600));
        let put = |t: &str, x: f32, y: f32, f: HFONT| {
            let t = wide(t);
            SelectObject(dc, f);
            let mut r = RECT { left: (x - s(60.0)) as i32, top: (y - s(30.0)) as i32, right: (x + s(60.0)) as i32, bottom: (y + s(30.0)) as i32 };
            DrawTextW(dc, t.as_ptr(), (t.len() - 1) as i32, &mut r, DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        };
        let mut v = 0.0;
        while v <= top + 0.1 {
            let (x, y) = at(v / top, r0 * 0.62);
            put(&format!("{v:.0}"), x, y, small);
            v += step * if top >= 320.0 { 2.0 } else { 1.0 };
        }
        put(&format!("{speed:.0}"), cx, cy + r0 * 0.30, big);
        put("km/h", cx, cy + r0 * 0.56, small);
        put(&format!("{:.0} mph", speed / 1.609), cx, cy + r0 * 0.74, small);
        GdiFlush();
        let n = cover.len();
        cover.copy_from_slice(std::slice::from_raw_parts(bits as *const u32, n));
        SelectObject(dc, old);
        DeleteObject(big);
        DeleteObject(small);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    let needle = shown / top;
    let (nx, ny) = at(needle, r0 * 0.80);
    let mut px = vec![0u32; (w * w) as usize];
    for y in 0..w {
        for x in 0..w {
            let (dx, dy) = (x as f32 + 0.5 - cx, cy - (y as f32 + 0.5));
            let r = dx.hypot(dy);
            if r > r0 + 1.0 {
                continue;
            }
            let mut u = 225.0 - dy.atan2(dx).to_degrees();
            if u < 0.0 {
                u += 360.0;
            }
            let f = u / 270.0;
            let on_dial = f <= 1.0;
            let edge = (r0 - r + 0.5).clamp(0.0, 1.0);
            let (mut c, mut a) = (NIGHT, 0.82 * edge);
            let mut over = |col: u32, cov: f32| {
                if cov > 0.0 {
                    let mix = |sh: u32| ((((c >> sh) & 0xff) as f32 * (1.0 - cov) + ((col >> sh) & 0xff) as f32 * cov) as u32) << sh;
                    c = mix(16) | mix(8) | mix(0);
                    a = a + (1.0 - a) * cov;
                }
            };
            let band = |lo: f32, hi: f32| ((r - lo + 0.5).min(hi - r + 0.5)).clamp(0.0, 1.0);
            over(if on_dial { dial_colour(f) } else { header() }, band(r0 - s(4.0), r0 - s(1.5)) * edge);
            if on_dial {
                over(if f <= needle { dial_colour(f) } else { 0x4a2a3a }, band(r0 * 0.83, r0 * 0.88));
                let along = |stp: f32| {
                    let t = f * top / stp;
                    (t - t.round()).abs() * stp / top * 270f32.to_radians() * r
                };
                let tick = |stp: f32, inner: f32, half: f32| (half + 0.5 - along(stp)).clamp(0.0, 1.0) * band(r0 * inner, r0 * 0.88);
                over(0xf4f0f0, tick(step, 0.74, s(1.4)));
                over(DIM, tick(step / 2.0, 0.79, s(0.8)));
            }
            let tc = (cover[(y * w + x) as usize] >> 8 & 0xff) as f32 / 255.0;
            over(if dx.abs() < r0 * 0.38 && dy < -r0 * 0.05 { 0xffffff } else { DIM }, tc);
            let (vx, vy) = (nx - cx, -(ny - cy));
            let len2 = vx * vx + vy * vy;
            let t = ((dx * vx + dy * vy) / len2).clamp(-0.12, 1.0);
            let d = (dx - vx * t).hypot(dy - vy * t);
            over(header(), (s(2.2) + 0.5 - d).clamp(0.0, 1.0));
            over(theme()[2], (s(7.0) + 0.5 - r).clamp(0.0, 1.0));
            let a8 = (a.clamp(0.0, 1.0) * 255.0) as u32;
            let pm = |sh: u32| (((c >> sh) & 0xff) * a8 / 255) << sh;
            px[(y * w + x) as usize] = a8 << 24 | pm(16) | pm(8) | pm(0);
        }
    }
    Some((w, w, px))
}

/// A fingerprint of one overlay frame: its size, where it goes and every pixel (FNV-1a).
fn frame_key(w: i32, h: i32, at: POINT, pixels: &[u32]) -> u64 {
    let mut k = 0xcbf2_9ce4_8422_2325u64;
    for v in [w as u32, h as u32, at.x as u32, at.y as u32].iter().chain(pixels) {
        k = (k ^ *v as u64).wrapping_mul(0x0100_0000_01b3);
    }
    k
}

/// True when `key` differs from the last frame pushed, and remembers it.
fn push_needed(last: &mut u64, key: u64) -> bool {
    std::mem::replace(last, key) != key
}

unsafe fn draw(h: HWND, origin: POINT, client_w: i32, client_h: i32) {
    unsafe {
        static LAST: Mutex<u64> = Mutex::new(0);
        let open = MENU.lock().unwrap().open;
        let banner = if open { None } else { closed_banner() };
        let gauge = (!open && banner.is_none()).then(crate::toggles::gauge).flatten();
        let coords = (!open && banner.is_none() && gauge.is_none()).then(crate::toggles::coords_text).flatten();
        let frame = crate::perf::timed(crate::perf::RENDER, || {
            if open {
                render(client_h)
            } else if let Some((t, keys)) = banner {
                render_prompt(client_h, &t, keys)
            } else if let Some((v, top)) = gauge {
                render_gauge(client_h, v, top)
            } else {
                coords.as_deref().and_then(|t| render_prompt(client_h, t, false))
            }
        });
        let Some((w, hh, pixels)) = frame else {
            *LAST.lock().unwrap() = 0;
            return;
        };
        let m = (client_h as f32 / 1080.0 * 48.0) as i32;
        let c = if gauge.is_some() { 3 } else if coords.is_some() { 1 } else { CORNER.load(Ordering::Relaxed) % 4 };
        let dst = POINT { x: if c & 1 == 1 { origin.x + client_w - w - m } else { origin.x + m }, y: if c & 2 == 2 { origin.y + client_h - hh - m } else { origin.y + m } };
        if !push_needed(&mut LAST.lock().unwrap(), frame_key(w, hh, dst, &pixels)) {
            return;
        }
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -hh;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if !bmp.is_null() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
            let old = SelectObject(dc, bmp);
            let size = SIZE { cx: w, cy: hh };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            UpdateLayeredWindow(h, screen, &dst, &size, dc, &src, 0, &blend, ULW_ALPHA);
            SelectObject(dc, old);
            DeleteObject(bmp);
        }
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

pub fn snapshot(name: &str, client_h: i32) -> String {
    let Some((w, h, px)) = render(client_h) else { return "render failed".into() };
    let mut rgb = Vec::with_capacity(px.len() * 3);
    for p in px {
        let a = p >> 24;
        let c = |sh: u32| (((p >> sh) & 0xff) + 0x50 * (255 - a) / 255) as u8;
        rgb.extend([c(16), c(8), c(0)]);
    }
    let Some(out) = crate::log::beside(&format!("{name}.png")) else { return "no log folder".into() };
    crate::shot::save(&out, w as usize, h as usize, &rgb);
    out.display().to_string()
}

pub fn search_remote(text: &str) -> String {
    let mut m = MENU.lock().unwrap();
    if m.index.is_empty() {
        rebuild(&mut m);
    }
    if m.sel.is_empty() {
        m.sel = vec![0];
    }
    if m.open {
        start_search(&mut m);
    }
    set_search(&mut m, text.to_string());
    let s = m.search.as_ref().unwrap();
    let out: Vec<String> = s
        .hits
        .iter()
        .enumerate()
        .filter_map(|(i, &h)| m.index.get(h).map(|f| format!("{}{}  \u{00b7} {}", if i == s.sel { "> " } else { "" }, row_label(&m, &f.row), section_name(f.section))))
        .collect();
    if !m.open {
        m.search = None;
    }
    if out.is_empty() { tr("Nothing matches. Try wanted, car, teleport").into() } else { out.join(" | ") }
}

pub fn remote(what: &str) -> String {
    let key = match what {
        "open" | "close" => {
            let mut m = MENU.lock().unwrap();
            m.open = what == "open";
            OPEN.store(m.open, Ordering::Relaxed);
            end_search(&mut m);
            if m.open && m.cats[0].is_empty() {
                load_all(&mut m);
            }
            if m.rows.is_empty() {
                m.sel = vec![0];
                rebuild(&mut m);
            }
            return what.into();
        }
        "prompt" => {
            *PROMPT.lock().unwrap() = Some(("Car on its side", Some(16), 36, std::time::Instant::now()));
            return "prompt shown".into();
        }
        "rows" => {
            let m = MENU.lock().unwrap();
            let sel = *m.sel.last().unwrap_or(&0);
            return m.rows.iter().enumerate().map(|(i, r)| format!("{}{}", if i == sel { "> " } else { "" }, row_label(&m, r))).collect::<Vec<_>>().join(" | ");
        }
        "up" => Key::Move(1),
        "down" => Key::Move(2),
        "back" => Key::Move(6),
        "left" => Key::Move(3),
        "right" => Key::Move(4),
        "enter" => Key::Move(4),
        "run" => Key::Move(5),
        "tab" => Key::Tab,
        "tab-" => Key::Tabs(-1),
        "tab+" => Key::Tabs(1),
        "esc" => Key::Esc,
        "bksp" => Key::Bksp,
        "pgup" => Key::Jump(-10),
        "pgdn" => Key::Jump(10),
        "home" => Key::Jump(i32::MIN),
        "end" => Key::Jump(i32::MAX),
        _ => return "menu open|close|up|down|left|right|back|enter|run|tab|tab-|tab+|esc|bksp|pgup|pgdn|home|end|rows|search <text>|shot [name] [height]".into(),
    };
    KEYS.lock().unwrap().push_back(key);
    what.into()
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::guard("menu window", || unsafe { wndproc_inner(h, msg, wp, lp) })
}

unsafe fn wndproc_inner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER => {
                let open = (MENU.lock().unwrap().open || closed_banner().is_some() || crate::toggles::gauge().is_some() || crate::toggles::coords_text().is_some()) && crate::game_focused();
                if open && let Some(gw) = crate::shot::game_window() {
                    let mut r: RECT = std::mem::zeroed();
                    GetClientRect(gw, &mut r);
                    let mut o = POINT { x: 0, y: 0 };
                    ClientToScreen(gw, &mut o);
                    SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
                    crate::perf::timed(crate::perf::DRAW, || draw(h, o, r.right, r.bottom));
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                } else {
                    ShowWindow(h, SW_HIDE);
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(h);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, msg, wp, lp),
        }
    }
}

pub fn install() {
    let t = std::thread::spawn(|| unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS);
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let h = CreateWindowExW(ex, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 640, 480, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if h.is_null() {
            return log!("menu: overlay window not created");
        }
        SetTimer(h, 1, 50, None);
        HWND_.store(h as usize, Ordering::Relaxed);
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), inst, 0);
        if hook.is_null() {
            log!("menu: keyboard hook not set: menu keys also reach the game");
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
        OPEN.store(false, Ordering::Relaxed);
        TYPING.store(false, Ordering::Relaxed);
        UnregisterClassW(class.as_ptr(), inst);
    });
    *THREAD.lock().unwrap() = Some(t);
    log!("menu: F8 opens the menu (arrows or numpad: up/down move, right/Enter/5 open or run (right/6 also: more on a slider), left/4 back or less on a slider, Backspace back, PgUp/PgDn 10 rows, Home/End, Tab search)");
}

pub fn remove() {
    let h = HWND_.swap(0, Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_CLOSE, 0, 0) };
    }
    if let Some(t) = THREAD.lock().unwrap().take() {
        let _ = t.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_view_is_drawn_once() {
        let mut c = FrameCache::default();
        let mut drawn = 0;
        let mut draw = |v: u32| {
            drawn += 1;
            Some((1, 1, vec![v]))
        };
        let key = |status: &str| view_key(&("Player", status, 3usize), 1080);
        assert_eq!(c.get(key("ok"), || draw(1)), Some((1, 1, vec![1])));
        assert_eq!(c.get(key("ok"), || draw(2)), Some((1, 1, vec![1])), "same view: the last frame again");
        assert_eq!(c.get(key("done"), || draw(3)), Some((1, 1, vec![3])), "a changed line draws anew");
        assert_eq!(c.get(view_key(&("Player", "done", 3usize), 720), || draw(4)), Some((1, 1, vec![4])), "a new window size draws anew");
        assert_eq!(c.get(key("done"), || None), None, "a failed draw is not kept");
        assert_eq!(c.get(key("done"), || draw(5)), Some((1, 1, vec![5])));
        drop(draw);
        assert_eq!(drawn, 4);
    }

    #[test]
    fn unchanged_frame_is_not_pushed_again() {
        let px = vec![0xff00_0000u32; 64];
        let mut last = 0;
        assert!(push_needed(&mut last, frame_key(8, 8, POINT { x: 10, y: 20 }, &px)), "first frame is pushed");
        assert!(!push_needed(&mut last, frame_key(8, 8, POINT { x: 10, y: 20 }, &px)), "same frame, same place: skipped");
        let mut moved = px.clone();
        moved[63] = 0xffd4_537e;
        assert!(push_needed(&mut last, frame_key(8, 8, POINT { x: 10, y: 20 }, &moved)), "one pixel changed");
        assert!(push_needed(&mut last, frame_key(8, 8, POINT { x: 11, y: 20 }, &moved)), "window moved");
        assert!(push_needed(&mut last, frame_key(16, 4, POINT { x: 11, y: 20 }, &moved)), "size changed");
    }

    #[test]
    fn two_pane_plum_look() {
        let (w, px) = {
            let mut m = MENU.lock().unwrap();
            go_to(&mut m, Some(1), Row::Action(26));
            let v = view(&m);
            drop(m);
            let (w, _, px) = render_view(v, 1080).unwrap();
            (w, px)
        };
        let at = |x: i32, y: i32| px[(y * w + x) as usize];
        // The panel is drawn at 250 of 255 opacity, colours premultiplied.
        let panel = |c: u32| {
            let m = |sh: u32| (((c >> sh) & 0xff) * 250 / 255) << sh;
            (250u32 << 24) | m(16) | m(8) | m(0)
        };
        assert_eq!(at(3, 100), panel(C_OUTER), "dark sections column on the left");
        assert_eq!(at(w - 3, 100), panel(C_PANE), "plum rows pane on the right");
        assert_eq!(at(0, 0), 0, "rounded corner is clear");
    }

    #[test]
    #[ignore]
    fn menu_pngs() {
        let dir = std::path::PathBuf::from(std::env::var("WS_SHOT_DIR").unwrap_or(".".into()));
        crate::lang::set_code(&std::env::var("WS_SHOT_LANG").unwrap_or_default());
        for (name, section, row) in [("menu-quick", 0, Row::Action(94)), ("menu-player", 1, Row::Action(26)), ("menu-vehicles", 3, Row::Section(15)), ("menu-slider", 1, Row::Action(43)), ("menu-world-slider", 6, Row::Action(41)), ("menu-player-720", 1, Row::Action(26)), ("menu-menu-720", 12, Row::Action(42)), ("menu-clothes", 24, Row::Action(60)), ("menu-people", 5, Row::Action(64)), ("menu-language", 12, Row::Action(98))] {
            go_to(&mut MENU.lock().unwrap(), Some(section), row);
            let (w, h, px) = render(if name.ends_with("-720") { 720 } else { 1080 }).unwrap();
            let rgb: Vec<u8> = px.iter().flat_map(|p| {
                let a = p >> 24;
                let c = |sh: u32| (((p >> sh) & 0xff) + 0x50 * (255 - a) / 255) as u8;
                [c(16), c(8), c(0)]
            }).collect();
            assert!(crate::shot::save(&dir.join(format!("{name}.png")), w as usize, h as usize, &rgb));
        }
    }

    #[test]
    fn sections_nest_and_keep_every_row() {
        let old = [26, 29, 51, 28, 103, 116, 132, 133, 129, 135, 136, 123, 43, 76, 77, 78, 138, 139, 81, 82, 50, 65, 79, 119, 120, 104, 101, 118, 102, 49, 27, 100, 110, 137, 124, 23, 24, 25, 109, 117, 52, 126, 64, 45, 46, 44, 63, 47, 66, 48, 54, 2, 10, 3, 40, 67, 68, 69, 70, 131, 4, 11, 71, 72, 22, 34, 20, 21, 32, 30, 36, 37, 38, 121, 111, 112, 107, 113, 39, 19, 33, 14, 15, 18, 16, 17, 12, 55, 56, 41, 122, 31, 115, 114, 105, 106, 134, 75, 73, 74, 0, 1, 53, 62, 128, 127, 9, 5, 6, 7, 13, 130, 35];
        let all: Vec<usize> = SECTIONS.iter().flat_map(|x| x.2.iter().copied()).collect();
        assert!([85, 86, 87, 88, 89, 92, 93, 99, TOGGLE + 40, TOGGLE + 41].iter().all(|i| all.contains(i)));
        assert!(old.iter().all(|i| all.contains(i)), "{:?}", old.iter().filter(|i| !all.contains(i)).collect::<Vec<_>>());
        assert!((0..TOP).all(|k| parent(k).is_none()));
        assert!((TOP..SECTIONS.len()).all(|k| all.iter().filter(|&&i| i == SUB + k).count() == 1 && chain(k)[0] < TOP));
        assert_eq!(chain(16), [3, 16]);
        assert_eq!(SECTIONS[16].0, "Vehicle tuning");
        assert_eq!((SECTIONS[MONEY].0, SECTIONS[23].0, parent(23)), ("Money", "Keys", Some(12)));
        assert_eq!((SECTIONS[3].0, SECTIONS[7].0), ("Vehicles", "Police"));
        assert!([43, 105, 106, 143, 41, 55, 56, 46, 66, 52, 31, 12, 64].iter().all(|i| all.contains(i) || *i == 42));
        assert_eq!((step1(0, 4, true), step1(0, 4, false), step1(4, 4, true), step1(1, 4, false), step1(3, 4, false)), (1, 4, 1, 4, 2));
        assert!(slider(29).is_none() && slider(31) == Some((None, 4)));
    }

    #[test]
    fn tabs_cycle_and_wrap() {
        let mut m = MENU.lock().unwrap();
        go_to(&mut m, Some(TOP - 1), Row::Search);
        switch_tab(&mut m, 1);
        assert_eq!((tab(&m), m.sel.clone()), (0, vec![0]));
        switch_tab(&mut m, -1);
        assert_eq!(tab(&m), TOP - 1);
        go_to(&mut m, Some(16), Row::Action(30));
        assert_eq!((tab(&m), m.sel.len()), (3, 2), "a sub-section sits one level under its tab");
        switch_tab(&mut m, 1);
        assert_eq!((tab(&m), m.sel.len(), m.section), (4, 1, Some(4)));
        let h = *HERE.lock().unwrap();
        for t in 0..TOP {
            go_to(&mut m, Some(t), Row::Search);
            let first = SECTIONS[t].2.iter().copied().find(|&i| applies(i, &h)).unwrap();
            assert_eq!(row_key(&m.rows[0]), row_key(&item_row(first)), "tab {t}");
            assert!(!m.rows.iter().any(|r| matches!(r, Row::Search)), "no main list on tab {t}");
        }
        go_to(&mut m, None, Row::Section(5));
        assert_eq!(tab(&m), 5, "a search hit on a top section opens its tab");
        go_to(&mut m, None, Row::Search);
        assert_eq!(m.section, Some(0), "no main menu any more");
    }

    #[test]
    fn presets_only_name_existing_toggles() {
        use crate::presets::PRESETS;
        let m = MENU.lock().unwrap();
        let index = build_index(&m);
        for (name, set) in PRESETS {
            assert!(!set.is_empty(), "{name}");
            for &(t, _) in set {
                assert!(t < crate::toggles::NAMES.len() && !crate::toggles::NAMES[t].starts_with("Retired"), "{name}: {t}");
                assert!(index.iter().any(|f| row_key(&f.row) == TOGGLE + t), "{name}: toggle {t} is not in the menu");
            }
        }
        let calm = PRESETS[2].1;
        assert!(PRESETS[..2].iter().flat_map(|p| p.1).all(|&(t, _)| calm.contains(&(t, false))), "Calm turns off what the others turn on");
        assert_eq!(SECTIONS[0].0, "Quick");
        assert_eq!(SECTIONS[0].2[0], SUB + FAVORITES, "Favorites opens the Quick tab");
        assert!(SECTIONS[0].2[1..].iter().all(|&i| ROOT.get(i).is_some_and(|r| !r.starts_with("(retired"))));
        assert_eq!(SECTIONS[0].2.len(), PRESETS.len() + 2);
    }

    #[test]
    fn f_and_ctrl_digits_mark_rows() {
        assert_eq!(key_of(0x46, false), Some(Key::Fav));
        assert_eq!(key_of(0x46, true), Some(Key::Char('f')), "typing a search keeps F a letter");
        assert_eq!(item_id(&Row::Action(STOP_CAR)), Some(STOP_CAR));
        assert_eq!(item_id(&Row::Section(3)), Some(SUB + 3));
        assert_eq!(item_id(&Row::Section(FAVORITES)), None, "Favorites is not its own favourite");
        assert!(valid_item(STOP_CAR) && valid_item(TOGGLE + crate::toggles::CRUISE) && valid_item(SUB + 2));
        assert!(!valid_item(83) && !valid_item(TOGGLE + crate::toggles::POWER) && !valid_item(SUB + FAVORITES) && !valid_item(EXTRA + MORE.len()));
        let before = crate::favs::FAVS.lock().unwrap().clone();
        assert_eq!(mark_row(STOP_CAR, Key::Fav), "Stop the car: added to Favorites");
        assert_eq!(mark_row(STOP_CAR, Key::Fav), "Stop the car: taken off Favorites");
        *crate::favs::FAVS.lock().unwrap() = before;
    }

    #[test]
    fn menu_look_steps_round_and_paints() {
        assert_eq!(THEMES[1].1, [HEADER, PANEL, FOOT, TEAL], "Pink is still there");
        assert_eq!(THEMES[0].0, "Plum", "Plum is the default look");
        assert_eq!(SIZES[SIZE.load(Ordering::Relaxed)].1, 1.0, "Normal size by default");
        assert_eq!(step_look(MENU_COLOUR, false), "Menu colour: Grey");
        assert_eq!(step_look(MENU_COLOUR, true), "Menu colour: Plum");
        assert_eq!(step_look(MENU_SIZE, true), "Menu size: Large");
        assert!(slider(MENU_SIZE) == Some((Some(2), SIZES.len())));
        assert_eq!(slide_back_look(), "Menu size: Normal");
    }

    fn slide_back_look() -> String {
        step_look(MENU_SIZE, false)
    }

    #[test]
    fn extra_rows_are_on_a_page_with_help() {
        for k in 0..MORE.len() {
            assert!(SECTIONS.iter().any(|s| s.2.contains(&(EXTRA + k))), "{} is on no page", MORE[k]);
            assert!(!MORE_HELP[k].is_empty(), "{} has no help", MORE[k]);
        }
        let m = MENU.lock().unwrap();
        assert_eq!(row_label(&m, &Row::Action(STOP_CAR)), "Stop the car");
        assert_eq!(row_label(&m, &Row::Action(PROFILE_2)), "Profile 3: empty");
        let k = SECTIONS.iter().position(|s| s.0 == "Profiles").unwrap();
        assert_eq!(SECTIONS[chain(k)[0]].0, "Menu", "Profiles sits in the Menu tab");
    }

    #[test]
    fn body_is_gone_and_clothes_are_back() {
        assert!(SECTIONS.iter().all(|s| s.0 != "Body"), "Palmline has no body page");
        let all: Vec<usize> = SECTIONS.iter().flat_map(|x| x.2.iter().copied()).collect();
        assert!([83, 84].iter().all(|i| !all.contains(i)), "body actions are off the menu (94-97 are the presets now)");
        let k = SECTIONS.iter().position(|s| s.0 == "Clothes").expect("a Clothes page");
        assert_eq!(SECTIONS[chain(k)[0]].0, "Character", "Clothes sits in the Character tab");
        assert_eq!(SECTIONS[k].2, &[60, 90, 57, 58, 59]);
        assert!(SECTIONS.iter().find(|s| s.0 == "People").unwrap().2.contains(&61), "bodyguards without clothes is in People");
        assert!([57, 58, 59, 60, 61, 90].iter().all(|&i| !ROOT[i].starts_with("(retired")), "clothes rows have names");
        assert!(crate::people::NEAR_ACTIONS.ends_with(&["Take clothes off", "Put clothes back"]), "nearby people can be undressed");
    }

    #[test]
    fn keys_cycle_and_skip_the_other() {
        use std::sync::atomic::AtomicU16;
        let (a, b) = (AtomicU16::new(0x7a), AtomicU16::new(0x7b));
        assert_eq!(super::next_key(&a, &b), 0x70);
        assert_eq!(super::next_key(&b, &a), 0x71);
        assert_eq!(super::key_name(0x77), "F8");
    }

    #[test]
    fn search_matches_words_synonyms_and_sections() {
        let rows = [("clear wanted level and heat", "police"), ("god mode", "player"), ("spawn a vehicle", "vehicles"), ("fix car", "car tuning"), ("to map waypoint", "teleport")];
        let find = |q: &str| search_hits(rows.iter().copied(), q);
        assert_eq!(find("WANTED"), [0]);
        assert_eq!(find("wanted clear"), [0]);
        assert_eq!(find("police"), [0]);
        assert_eq!(find("car"), [2, 3]);
        assert_eq!(find("tp"), [4]);
        assert_eq!(find("teleport"), [4]);
        assert!(find("xyzzy").is_empty());
        assert!(find("  ").is_empty());
        assert_eq!(jump(3, 20, 10), 13);
        assert_eq!(jump(3, 20, -10), 0);
        assert_eq!(jump(3, 20, i32::MAX), 19);
        assert_eq!(jump(3, 20, i32::MIN), 0);
    }

    fn english_keys() -> std::collections::BTreeSet<String> {
        use crate::{esp, people, toggles};
        let mut v: Vec<&str> = Vec::new();
        v.extend(SECTIONS.iter().flat_map(|s| [s.0, s.1]));
        v.extend(TAB_NAMES);
        v.extend(ROOT.iter().copied().filter(|r| !["Jason", "Lucia"].contains(r)));
        v.extend(toggles::NAMES);
        v.extend(MORE);
        v.extend(VEHICLE_CLASSES.iter().map(|c| c.1).chain(["Other", "D-pad down"]));
        v.extend(crate::aim::ACTIONS);
        v.extend(THEMES.iter().map(|t| t.0).chain(SIZES.iter().map(|s| s.0)));
        v.extend(VAR_GROUPS.iter().chain(&CORNERS).chain(&people::NEAR_ACTIONS));
        v.extend(TIMES.iter().map(|t| t.1).chain(DIRTS.iter().map(|d| d.0)).chain(FLY_KEYS.iter().map(|f| f.1)));
        v.extend(toggles::WEATHERS.iter().map(|w| w.0).chain(toggles::VIGNETTES.iter().map(|w| w.0)).chain(toggles::FLY.iter().map(|w| w.0)).chain(esp::MODES.iter().map(|m| m.0)));
        {
            let m = MENU.lock().unwrap();
            let rows = (0..SECTIONS.len()).map(Row::Section).chain((0..TOGGLE + toggles::NAMES.len()).chain(EXTRA..EXTRA + MORE.len()).map(Row::Action));
            for r in rows.chain([Row::Search, Row::Slot(0), Row::Saved(0), Row::Pick(0, 0), Row::Pick(0, 1)]) {
                v.push(help_en(&m, &r));
            }
            TRACKED.store(true, Ordering::Relaxed);
            v.push(help_en(&m, &Row::Action(32)));
            TRACKED.store(false, Ordering::Relaxed);
        }
        let retired = |s: &str| s.is_empty() || s.starts_with("Retired") || s.starts_with("(retired");
        let mut keys: std::collections::BTreeSet<String> = v.into_iter().filter(|s| !retired(s)).map(String::from).collect();
        for e in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let text = std::fs::read_to_string(e.unwrap().path()).unwrap_or_default();
            let src: String = text.lines().filter(|l| !l.trim_start().starts_with("//")).flat_map(|l| [l, "
"]).collect();
            for (i, _) in src.match_indices("tr(\"") {
                if src[..i].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let (mut s, mut it) = (String::new(), src[i + 4..].chars());
                while let Some(c) = it.next() {
                    match c {
                        '"' => break,
                        '\\' => s.extend(it.next()),
                        c => s.push(c),
                    }
                }
                keys.insert(s);
            }
        }
        keys
    }

    fn translations_dir() -> std::path::PathBuf {
        std::env::var_os("PALMLINE_TRANSLATIONS").map(std::path::PathBuf::from).unwrap_or_else(|| {
            let core = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
            [core.join("../translations"), core.join("../../palmline-public/translations")].into_iter().find(|d| d.is_dir()).unwrap_or_else(|| core.join("../translations"))
        })
    }

    #[test]
    fn every_language_has_every_string() {
        let keys = english_keys();
        let mut missing = Vec::new();
        for e in std::fs::read_dir(translations_dir()).into_iter().flatten().flatten() {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if !name.ends_with(".toml") || name == "en.toml" {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let have: std::collections::BTreeSet<&str> = text.lines().filter(|l| l.starts_with('"') && !l.trim_end().ends_with("= \"\"")).filter_map(|l| l[1..].split('"').next()).collect();
            let gone: Vec<&str> = keys.iter().map(String::as_str).filter(|k| !k.contains('"') && !have.contains(k)).collect();
            if !gone.is_empty() {
                missing.push(format!("{name}: {} missing: {gone:?}", gone.len()));
            }
        }
        assert!(missing.is_empty(), "translate every new string into every language:
{}", missing.join("
"));
    }

    #[test]
    fn en_toml() {
        let keys = english_keys();
        assert!(keys.len() > 300 && keys.contains("Invincible (god mode)") && keys.contains("Language") && keys.contains("ON"));
        assert!(!keys.contains("Jason") && !keys.contains("Psycho") && !keys.contains("Mandy"), "game names are not ours to translate");
        let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let mut out = String::from(concat!(
            "# Palmline menu text: the English originals. Written from the mod's code: do not edit by hand.\n",
            "#\n",
            "# To translate: copy this file to <language code>.toml (zh-CN.toml, de.toml, pt-BR.toml, ...),\n",
            "# set `language` to the language's own name, and translate the right-hand side of each line.\n",
            "# Keep the left-hand side exactly as it is. A line left out or empty shows the English.\n",
            "# Names from the game (people, vehicles, places) are not in here: they stay as the game has them.\n",
            "# How to send it: CONTRIBUTING.md.\n",
            "\n",
            "language = \"English\"\n",
            "# A Windows font for scripts Segoe UI lacks, e.g. \"Microsoft YaHei UI\" (Chinese), \"Yu Gothic UI\" (Japanese),\n",
            "# \"Malgun Gothic\" (Korean). Leave it out for Latin, Cyrillic or Greek.\n",
            "# font = \"\"\n",
            "\n",
            "[strings]\n",
        ));
        for k in &keys {
            out += &format!("{} = {}\n", q(k), q(k));
        }
        let dir = translations_dir();
        let path = dir.join("en.toml");
        if std::fs::read_to_string(&path).ok().as_deref() != Some(out.as_str()) {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &out).unwrap();
            println!("{} written ({} strings): commit it", path.display(), keys.len());
        }
    }
}
