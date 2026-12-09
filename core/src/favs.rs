// Palmline, based on worldsmith by worldsmithh (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

//! Favourite rows (F on a row) and row hotkeys (Ctrl + 1-9 on a row). A row is its menu item number:
//! an action number, or `SUB + k` for page k.

use std::sync::Mutex;

pub const MAX_FAVS: usize = 24;
pub const BIND_KEYS: usize = 9;
pub const MAX_CARS: usize = 24;

pub static FAVS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// Favourite cars, by model key (F on a car in the vehicle list).
pub static CARS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Ctrl + 1..9: the row each runs.
pub static BINDS: Mutex<[Option<usize>; BIND_KEYS]> = Mutex::new([None; BIND_KEYS]);

/// Adds `id` to the favourites or takes it off; true when it is a favourite now.
pub fn flip(list: &mut Vec<usize>, id: usize) -> bool {
    if let Some(k) = list.iter().position(|&x| x == id) {
        list.remove(k);
        return false;
    }
    if list.len() >= MAX_FAVS {
        list.remove(0);
    }
    list.push(id);
    true
}

/// Adds a car to the favourite cars or takes it off; true when it is a favourite now.
pub fn flip_car(list: &mut Vec<u64>, hash: u64) -> bool {
    if let Some(k) = list.iter().position(|&x| x == hash) {
        list.remove(k);
        return false;
    }
    if list.len() >= MAX_CARS {
        list.remove(0);
    }
    list.push(hash);
    true
}

/// Binds Ctrl + `key` (0-based) to `id`, or unbinds it when it already runs `id`; a row has one key at most.
/// True when it is bound now.
pub fn bind(binds: &mut [Option<usize>; BIND_KEYS], key: usize, id: usize) -> bool {
    if binds[key] == Some(id) {
        binds[key] = None;
        return false;
    }
    binds.iter_mut().filter(|b| **b == Some(id)).for_each(|b| *b = None);
    binds[key] = Some(id);
    true
}

/// The Ctrl key bound to `id`, 1-based.
pub fn key_of(id: usize) -> Option<usize> {
    BINDS.lock().unwrap().iter().position(|&b| b == Some(id)).map(|k| k + 1)
}

pub fn to_settings() -> String {
    let favs: Vec<String> = FAVS.lock().unwrap().iter().map(|v| v.to_string()).collect();
    let binds: Vec<String> = BINDS.lock().unwrap().iter().map(|b| b.map_or("-".into(), |v| v.to_string())).collect();
    let cars: Vec<String> = CARS.lock().unwrap().iter().map(|v| format!("{v:x}")).collect();
    format!("favs={}\nbinds={}\ncarfavs={}\n", favs.join(","), binds.join(","), cars.join(","))
}

/// Restores from settings; `valid` says which rows still exist.
pub fn from_settings(get: &dyn Fn(&str) -> Option<String>, valid: &dyn Fn(usize) -> bool) {
    let favs: Vec<usize> = get("favs").unwrap_or_default().split(',').filter_map(|v| v.trim().parse().ok()).filter(|&v| valid(v)).take(MAX_FAVS).collect();
    *FAVS.lock().unwrap() = favs;
    let mut binds = [None; BIND_KEYS];
    for (k, v) in get("binds").unwrap_or_default().split(',').take(BIND_KEYS).enumerate() {
        binds[k] = v.trim().parse().ok().filter(|&v| valid(v));
    }
    *BINDS.lock().unwrap() = binds;
    *CARS.lock().unwrap() = get("carfavs").unwrap_or_default().split(',').filter_map(|v| u64::from_str_radix(v.trim(), 16).ok()).take(MAX_CARS).collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favourites_flip_and_keep_the_newest() {
        let mut l = vec![];
        assert!(flip(&mut l, 5));
        assert!(flip(&mut l, 7));
        assert!(!flip(&mut l, 5));
        assert_eq!(l, [7]);
        for i in 0..MAX_FAVS {
            flip(&mut l, 100 + i);
        }
        assert_eq!(l.len(), MAX_FAVS);
        assert_eq!(l[0], 100, "the oldest goes when the list is full");
    }

    #[test]
    fn favourite_cars_flip_and_round_trip() {
        let mut l = vec![];
        assert!(flip_car(&mut l, 0xabc));
        assert!(flip_car(&mut l, 0x1));
        assert!(!flip_car(&mut l, 0xabc));
        assert_eq!(l, [1]);
        *CARS.lock().unwrap() = vec![0xa10b_b1f7_eda7_d841, 7];
        let text = to_settings();
        assert!(text.ends_with("carfavs=a10bb1f7eda7d841,7\n"));
        *CARS.lock().unwrap() = vec![];
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
        from_settings(&get, &|_| true);
        assert_eq!(*CARS.lock().unwrap(), [0xa10b_b1f7_eda7_d841, 7]);
        from_settings(&|_| None, &|_| true);
        assert!(CARS.lock().unwrap().is_empty());
    }

    #[test]
    fn a_key_runs_one_row_and_a_row_has_one_key() {
        let mut b = [None; BIND_KEYS];
        assert!(bind(&mut b, 0, 300));
        assert!(bind(&mut b, 2, 300));
        assert_eq!((b[0], b[2]), (None, Some(300)), "moving a row to another key frees the old one");
        assert!(bind(&mut b, 2, 26));
        assert_eq!(b[2], Some(26));
        assert!(!bind(&mut b, 2, 26), "the same key again unbinds");
        assert_eq!(b[2], None);
    }

    #[test]
    fn settings_round_trip_drops_rows_that_are_gone() {
        *FAVS.lock().unwrap() = vec![26, 999, 300];
        *BINDS.lock().unwrap() = [Some(300), None, Some(999), None, None, None, None, None, None];
        let text = to_settings();
        assert_eq!(text, "favs=26,999,300\nbinds=300,-,999,-,-,-,-,-,-\ncarfavs=\n");
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
        from_settings(&get, &|v| v != 999);
        assert_eq!(*FAVS.lock().unwrap(), [26, 300]);
        assert_eq!(key_of(300), Some(1));
        assert_eq!(BINDS.lock().unwrap()[2], None);
        from_settings(&|_| None, &|_| true);
        assert!(FAVS.lock().unwrap().is_empty() && key_of(300).is_none());
    }
}
