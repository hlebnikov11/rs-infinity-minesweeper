// src/main.rs
mod arts;
mod net;

use arts::CHARACTERS;
use crossterm::{
    cursor::Show,
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use net::{DiscoveredHost, DiscoveryClient, HostDiscovery, MatchConfig, NetConn, NetMode, NetMsg};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
    Frame, Terminal,
};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::{self, Read},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use unicode_width::UnicodeWidthStr;

const LEGACY_FILE: &str = ".infinite-minesweeper-best";
const SAVE_DIR: &str = "infinite-minesweeper";
const SAVE_FILE: &str = "save.dat";
const DEFAULT_SCALE: u8 = 2;
const MIN_SCALE: u8 = 1;
const MAX_SCALE: u8 = 4;
const SCROLL_STEP: i32 = 3;
const FAST_STEP: i32 = 5;
const POPUP_BG: Color = Color::Indexed(236);

const BLANK: [&str; 7] = ["", " ", "  ", "   ", "    ", "     ", "      "];
const SHADE: [&str; 7] = ["", "░", "░░", "░░░", "░░░░", "░░░░░", "░░░░░░"];
const NUM_GLYPHS: [&str; 8] = ["1", "2", "3", "4", "5", "6", "7", "8"];

fn cell_size(level: u8) -> (u16, u16) {
    match level.clamp(MIN_SCALE, MAX_SCALE) {
        1 => (1, 1),
        2 => (2, 1),
        3 => (4, 2),
        _ => (6, 3),
    }
}

fn format_mmss(total_secs: u64) -> String {
    format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Progress {
    best: usize,
    total_opened: usize,
    selected_idx: usize,
}

fn parse_progress(text: &str) -> Progress {
    let nums: Vec<usize> = text
        .split_whitespace()
        .filter_map(|part| part.parse().ok())
        .collect();
    match nums.as_slice() {
        [] => Progress::default(),
        [n] => Progress {
            best: *n,
            total_opened: *n,
            selected_idx: 0,
        },
        [best, total, ..] => Progress {
            best: *best,
            total_opened: *total,
            selected_idx: nums.get(2).copied().unwrap_or(0),
        },
    }
}

fn load_save_from(path: &Path) -> Progress {
    fs::read_to_string(path)
        .map(|s| parse_progress(&s))
        .unwrap_or_default()
}

fn save_to(path: &Path, progress: &Progress) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(
        path,
        format!(
            "{} {} {}\n",
            progress.best, progress.total_opened, progress.selected_idx
        ),
    );
}

fn load_with_migration(new_path: &Path, legacy_paths: &[PathBuf]) -> Progress {
    if new_path.exists() {
        return load_save_from(new_path);
    }
    for legacy in legacy_paths {
        if legacy.exists() {
            let progress = load_save_from(legacy);
            save_to(new_path, &progress);
            return progress;
        }
    }
    Progress::default()
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

fn save_base_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("APPDATA").filter(|v| !v.is_empty()))
            .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        home_dir().map(|home| home.join("Library").join("Application Support"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".local").join("share")))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        home_dir()
    }
}

fn save_path() -> PathBuf {
    let base = save_base_dir().unwrap_or_else(std::env::temp_dir);
    base.join(SAVE_DIR).join(SAVE_FILE)
}

fn legacy_save_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = home_dir() {
        paths.push(home.join(LEGACY_FILE));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(profile).join(LEGACY_FILE);
        if !paths.contains(&candidate) {
            paths.push(candidate);
        }
    }
    paths
}

fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn random_seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    splitmix64(now ^ counter.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Drag {
    last_col: u16,
    last_row: u16,
    acc_x: i32,
    acc_y: i32,
}

impl Drag {
    fn new(column: u16, row: u16) -> Self {
        Self {
            last_col: column,
            last_row: row,
            acc_x: 0,
            acc_y: 0,
        }
    }
}

struct Game {
    seed: u64,
    scale: u8,
    camera: (i32, i32),
    generated: HashSet<(i32, i32)>,
    revealed: HashSet<(i32, i32)>,
    flagged: HashSet<(i32, i32)>,
    safe_zone: Option<(i32, i32)>,
    exploded: Option<(i32, i32)>,
    dragging: Option<Drag>,
    game_over: bool,
    popup_visible: bool,
    needs_center: bool,
    board_inner: Rect,
    hover: Option<(i32, i32)>,
    peer_cursor: Option<(i32, i32)>,
    pressed: Option<(i32, i32, MouseButton)>,
    best: usize,
    total_opened: usize,
    selected_idx: usize,
    viewed_idx: usize,
    new_unlock: Option<usize>,
    was_unlocked: Vec<bool>,
    art_scroll: usize,
    art_max_scroll: usize,
    save_path: PathBuf,
    density: u8,
    hard_mode: bool,
    finite: Option<(u16, u16)>,
    time_limit: u32,
    started_at: Option<Instant>,
    track_progress: bool,
    peer_progress: Option<(usize, usize)>,
    net_note: Option<String>,
    no_chord: bool,
    no_flags: bool,
    fog: bool,
    won: bool,
    time_up: bool,
    result_note: Option<String>,
    last_click: Option<(i32, i32)>,
}

fn finite_bounds(finite: Option<(u16, u16)>) -> Option<(i32, i32, i32, i32)> {
    let (w, h) = finite?;
    let w = w.max(1) as i32;
    let h = h.max(1) as i32;
    Some((0, 0, w, h))
}

fn initial_generated(finite: Option<(u16, u16)>) -> HashSet<(i32, i32)> {
    let mut generated = HashSet::new();
    if let Some((x0, y0, x1, y1)) = finite_bounds(finite) {
        for y in y0..y1 {
            for x in x0..x1 {
                generated.insert((x, y));
            }
        }
    } else {
        for y in -1..=1 {
            for x in -1..=1 {
                generated.insert((x, y));
            }
        }
    }
    generated
}

impl Game {
    fn new() -> Self {
        let path = save_path();
        let progress = load_with_migration(&path, &legacy_save_paths());
        Self::with_progress_at(random_seed(), progress, path)
    }

    fn with_progress_at(seed: u64, progress: Progress, save_path: PathBuf) -> Self {
        let was_unlocked: Vec<bool> = (0..CHARACTERS.len())
            .map(|i| arts::is_unlocked(i, progress.best, progress.total_opened))
            .collect();
        let selected_idx = if progress.selected_idx < CHARACTERS.len()
            && arts::is_unlocked(progress.selected_idx, progress.best, progress.total_opened)
        {
            progress.selected_idx
        } else {
            (0..CHARACTERS.len())
                .find(|&i| arts::is_unlocked(i, progress.best, progress.total_opened))
                .unwrap_or(0)
        };
        Self {
            seed,
            scale: DEFAULT_SCALE,
            camera: (0, 0),
            generated: initial_generated(None),
            revealed: HashSet::new(),
            flagged: HashSet::new(),
            safe_zone: None,
            exploded: None,
            dragging: None,
            game_over: false,
            popup_visible: false,
            needs_center: true,
            board_inner: Rect::default(),
            hover: Some((0, 0)),
            peer_cursor: None,
            pressed: None,
            best: progress.best,
            total_opened: progress.total_opened,
            selected_idx,
            viewed_idx: selected_idx,
            new_unlock: None,
            was_unlocked,
            art_scroll: 0,
            art_max_scroll: 0,
            save_path,
            density: 15,
            hard_mode: false,
            finite: None,
            time_limit: 0,
            started_at: None,
            track_progress: true,
            peer_progress: None,
            net_note: None,
            no_chord: false,
            no_flags: false,
            fog: false,
            won: false,
            time_up: false,
            result_note: None,
            last_click: None,
        }
    }

    fn with_match_config(
        seed: u64,
        progress: Progress,
        save_path: PathBuf,
        config: &MatchConfig,
    ) -> Self {
        let mut game = Self::with_progress_at(seed, progress, save_path);
        game.track_progress = false;
        game.apply_match_config(config);
        game
    }

    fn apply_match_config(&mut self, config: &MatchConfig) {
        self.seed = config.seed;
        self.density = config.density.clamp(5, 40);
        self.hard_mode = config.hard_mode;
        self.finite = if config.infinite {
            None
        } else {
            Some((config.width.max(4), config.height.max(4)))
        };
        self.time_limit = config.time_limit;
        self.started_at = None;
        self.scale = DEFAULT_SCALE;
        self.camera = (0, 0);
        self.generated = initial_generated(self.finite);
        self.revealed.clear();
        self.flagged.clear();
        self.safe_zone = None;
        self.exploded = None;
        self.dragging = None;
        self.game_over = false;
        self.popup_visible = false;
        self.needs_center = true;
        self.hover = Some(self.start_cursor());
        self.peer_cursor = None;
        self.pressed = None;
        self.new_unlock = None;
        self.was_unlocked = (0..CHARACTERS.len())
            .map(|i| arts::is_unlocked(i, self.best, self.total_opened))
            .collect();
        self.art_scroll = 0;
        self.art_max_scroll = 0;
        self.peer_progress = None;
        self.net_note = None;
        self.no_chord = false;
        self.no_flags = false;
        self.fog = false;
        self.won = false;
        self.time_up = false;
        self.result_note = None;
        self.last_click = None;
    }

    fn in_bounds(&self, x: i32, y: i32) -> bool {
        match finite_bounds(self.finite) {
            Some((x0, y0, x1, y1)) => x >= x0 && x < x1 && y >= y0 && y < y1,
            None => true,
        }
    }

    fn progress(&self) -> Progress {
        Progress {
            best: self.best,
            total_opened: self.total_opened,
            selected_idx: self.selected_idx,
        }
    }

    fn save_progress(&self) {
        save_to(&self.save_path, &self.progress());
    }

    fn is_mine(&self, x: i32, y: i32) -> bool {
        if !self.in_bounds(x, y) {
            return false;
        }
        if let Some(safe) = self.safe_zone {
            let radius = if self.hard_mode { 0 } else { 1 };
            if (x as i64 - safe.0 as i64).abs() <= radius
                && (y as i64 - safe.1 as i64).abs() <= radius
            {
                return false;
            }
        }
        let key = ((x as u32 as u64) << 32) | (y as u32 as u64);
        let h = splitmix64(self.seed ^ splitmix64(key));
        (h % 100) < self.density as u64
    }

    fn count_mines(&self, x: i32, y: i32) -> u8 {
        let mut count = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                if (dx != 0 || dy != 0) && self.is_mine(x.wrapping_add(dx), y.wrapping_add(dy)) {
                    count += 1;
                }
            }
        }
        count
    }

    fn update_best(&mut self) {
        if self.revealed.len() > self.best {
            self.best = self.revealed.len();
        }
    }

    fn check_unlocks(&mut self) {
        let len = CHARACTERS.len();
        if self.was_unlocked.len() != len {
            self.was_unlocked = vec![false; len];
        }
        for i in 0..len {
            let now_unlocked = arts::is_unlocked(i, self.best, self.total_opened);
            if now_unlocked && !self.was_unlocked[i] {
                self.was_unlocked[i] = true;
                self.new_unlock = Some(i);
            }
        }
    }

    fn allows_best(&self) -> bool {
        self.finite.is_none() && self.density >= 15
    }

    fn finish_game_over(&mut self) {
        self.game_over = true;
        self.popup_visible = true;
        self.pressed = None;
        if self.track_progress && self.allows_best() {
            self.update_best();
        }
        if !arts::is_unlocked(self.selected_idx, self.best, self.total_opened) {
            self.selected_idx = (0..CHARACTERS.len())
                .find(|&i| arts::is_unlocked(i, self.best, self.total_opened))
                .unwrap_or(0);
        }
        self.viewed_idx = self.selected_idx;
        self.art_scroll = 0;
        if self.track_progress {
            self.save_progress();
        }
    }

    fn finish_time_up(&mut self) {
        if self.game_over {
            return;
        }
        self.time_up = true;
        self.game_over = true;
        self.popup_visible = true;
        self.pressed = None;
        self.art_scroll = 0;
        self.result_note = Some(if self.finite.is_some() {
            "Время вышло — поражение".to_string()
        } else {
            format!(
                "Время вышло! Time Attack: открыто {} клеток",
                self.revealed.len()
            )
        });
        if self.track_progress {
            self.save_progress();
        }
    }

    fn view_character(&mut self, delta: isize) {
        let len = CHARACTERS.len();
        if len == 0 {
            return;
        }
        self.viewed_idx = (self.viewed_idx as isize + delta).rem_euclid(len as isize) as usize;
        self.art_scroll = 0;
        if arts::is_unlocked(self.viewed_idx, self.best, self.total_opened) {
            self.selected_idx = self.viewed_idx;
            self.save_progress();
        }
    }

    fn generate_around(&mut self, cx: i32, cy: i32, radius: i32) {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let (nx, ny) = (cx.wrapping_add(dx), cy.wrapping_add(dy));
                if self.in_bounds(nx, ny) {
                    self.generated.insert((nx, ny));
                }
            }
        }
    }

    fn reveal_collect(&mut self, x: i32, y: i32) -> Vec<(i32, i32)> {
        let mut newly_revealed = Vec::new();
        if self.game_over
            || !self.generated.contains(&(x, y))
            || self.revealed.contains(&(x, y))
            || self.flagged.contains(&(x, y))
        {
            return newly_revealed;
        }
        if self.started_at.is_none() {
            self.started_at = Some(Instant::now());
        }
        if self.safe_zone.is_none() {
            self.safe_zone = Some((x, y));
        }
        if self.is_mine(x, y) {
            self.exploded = Some((x, y));
            self.finish_game_over();
            if self.track_progress {
                self.result_note = Some("Ты наступил на мину".to_string());
            }
            return newly_revealed;
        }

        let mut queue = VecDeque::new();
        if self.revealed.insert((x, y)) {
            self.generate_around(x, y, 2);
            queue.push_back((x, y));
            newly_revealed.push((x, y));
        }

        while let Some((cx, cy)) = queue.pop_front() {
            if self.count_mines(cx, cy) != 0 {
                continue;
            }
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let (nx, ny) = (cx.wrapping_add(dx), cy.wrapping_add(dy));
                    if self.in_bounds(nx, ny)
                        && !self.flagged.contains(&(nx, ny))
                        && self.revealed.insert((nx, ny))
                    {
                        self.generate_around(nx, ny, 2);
                        queue.push_back((nx, ny));
                        newly_revealed.push((nx, ny));
                    }
                }
            }
        }
        if self.track_progress {
            let newly = newly_revealed.len();
            self.total_opened = self.total_opened.saturating_add(newly);
            if self.allows_best() {
                self.update_best();
            }
            self.check_unlocks();
            if !self.game_over && self.is_complete() {
                self.game_over = true;
                self.popup_visible = true;
                self.pressed = None;
                self.won = true;
                self.viewed_idx = self.selected_idx;
                self.art_scroll = 0;
                self.result_note = Some(format!(
                    "Победа! Время: {}",
                    format_mmss(self.elapsed_secs() as u64)
                ));
                self.save_progress();
            }
        }
        newly_revealed
    }

    fn reveal(&mut self, x: i32, y: i32) {
        let _ = self.reveal_collect(x, y);
    }

    fn chord_collect(&mut self, x: i32, y: i32) -> Vec<(i32, i32)> {
        let mut newly_revealed = Vec::new();
        if self.no_chord
            || self.game_over
            || !self.generated.contains(&(x, y))
            || !self.revealed.contains(&(x, y))
            || self.is_mine(x, y)
        {
            return newly_revealed;
        }
        let mines = self.count_mines(x, y);
        if mines == 0 {
            return newly_revealed;
        }

        let mut flag_count = 0;
        let mut neighbors = Vec::new();

        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let (nx, ny) = (x.wrapping_add(dx), y.wrapping_add(dy));
                if !self.in_bounds(nx, ny) {
                    continue;
                }
                if self.flagged.contains(&(nx, ny)) {
                    flag_count += 1;
                } else if !self.revealed.contains(&(nx, ny)) {
                    neighbors.push((nx, ny));
                }
            }
        }

        if flag_count == mines {
            for (nx, ny) in neighbors {
                if self.game_over {
                    break;
                }
                newly_revealed.extend(self.reveal_collect(nx, ny));
            }
        }
        newly_revealed
    }

    fn toggle_flag(&mut self, x: i32, y: i32) {
        if self.no_flags
            || self.game_over
            || !self.generated.contains(&(x, y))
            || self.revealed.contains(&(x, y))
        {
            return;
        }
        if !self.flagged.remove(&(x, y)) {
            self.flagged.insert((x, y));
        }
    }

    fn chord(&mut self, x: i32, y: i32) {
        let _ = self.chord_collect(x, y);
    }

    fn chord_neighbors(&self, x: i32, y: i32) -> (u8, u8, Vec<(i32, i32)>) {
        let mines = self.count_mines(x, y);
        let mut flags = 0;
        let mut closed = Vec::new();
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let (nx, ny) = (x.wrapping_add(dx), y.wrapping_add(dy));
                if !self.in_bounds(nx, ny) {
                    continue;
                }
                if self.flagged.contains(&(nx, ny)) {
                    flags += 1;
                } else if !self.revealed.contains(&(nx, ny)) {
                    closed.push((nx, ny));
                }
            }
        }
        (mines, flags, closed)
    }

    fn apply_remote_safe_zone(&mut self, x: i32, y: i32) {
        self.safe_zone = Some((x, y));
    }

    fn apply_remote_reveal(&mut self, x: i32, y: i32) {
        if self.started_at.is_none() {
            self.started_at = Some(Instant::now());
        }
        if self.revealed.insert((x, y)) {
            self.generate_around(x, y, 2);
        }
    }

    fn apply_remote_set_flag(&mut self, x: i32, y: i32, flag: bool) {
        if flag {
            self.flagged.insert((x, y));
        } else {
            self.flagged.remove(&(x, y));
        }
    }

    fn force_explode(&mut self, x: i32, y: i32, note: Option<String>) {
        self.exploded = Some((x, y));
        self.game_over = true;
        self.popup_visible = true;
        self.pressed = None;
        self.art_scroll = 0;
        self.net_note = note;
    }

    fn total_safe_cells(&self) -> Option<usize> {
        let finite = self.finite?;
        let (x0, y0, x1, y1) = finite_bounds(Some(finite))?;
        let mut total = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                if !self.is_mine(x, y) {
                    total += 1;
                }
            }
        }
        Some(total)
    }

    fn progress_counts(&self) -> (usize, usize) {
        (self.revealed.len(), self.total_safe_cells().unwrap_or(0))
    }

    fn remaining_safe(&self) -> Option<usize> {
        self.total_safe_cells()
            .map(|total| total.saturating_sub(self.revealed.len()))
    }

    fn total_mines(&self) -> Option<usize> {
        let (w, h) = self.finite?;
        let total_cells = w as usize * h as usize;
        self.total_safe_cells()
            .map(|safe| total_cells.saturating_sub(safe))
    }

    fn is_complete(&self) -> bool {
        self.safe_zone.is_some()
            && self
                .total_safe_cells()
                .map(|total| self.revealed.len() >= total)
                .unwrap_or(false)
    }

    fn elapsed_secs(&self) -> f64 {
        self.started_at
            .map(|at| at.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    fn time_expired(&self) -> bool {
        self.time_limit > 0
            && self
                .started_at
                .map(|at| at.elapsed().as_secs() >= self.time_limit as u64)
                .unwrap_or(false)
    }

    fn remaining_secs(&self) -> Option<u64> {
        if self.time_limit == 0 {
            None
        } else {
            Some((self.time_limit as u64).saturating_sub(self.elapsed_secs().floor() as u64))
        }
    }

    fn visible_center(&self) -> (i32, i32) {
        let (cell_w, cell_h) = cell_size(self.scale);
        let cols = (self.board_inner.width / cell_w) as i32;
        let rows = (self.board_inner.height / cell_h) as i32;
        (
            self.camera.0.wrapping_add(cols / 2),
            self.camera.1.wrapping_add(rows / 2),
        )
    }

    fn set_scale_centered(&mut self, scale: u8) {
        let scale = scale.clamp(MIN_SCALE, MAX_SCALE);
        if scale == self.scale {
            return;
        }
        let center = self.visible_center();
        self.scale = scale;
        let (cell_w, cell_h) = cell_size(self.scale);
        let cols = (self.board_inner.width / cell_w) as i32;
        let rows = (self.board_inner.height / cell_h) as i32;
        self.camera = (
            center.0.wrapping_sub(cols / 2),
            center.1.wrapping_sub(rows / 2),
        );
    }

    fn zoom_in(&mut self) {
        if self.scale < MAX_SCALE {
            self.set_scale_centered(self.scale + 1);
        }
    }

    fn zoom_out(&mut self) {
        if self.scale > MIN_SCALE {
            self.set_scale_centered(self.scale - 1);
        }
    }

    fn recenter(&mut self, target: (i32, i32)) {
        let (cell_w, cell_h) = cell_size(self.scale);
        let cols = (self.board_inner.width / cell_w) as i32;
        let rows = (self.board_inner.height / cell_h) as i32;
        self.camera = (
            target.0.wrapping_sub(cols / 2),
            target.1.wrapping_sub(rows / 2),
        );
    }

    fn center_start_if_needed(&mut self) {
        if self.needs_center && self.board_inner.width > 0 && self.board_inner.height > 0 {
            self.recenter(self.start_cursor());
            self.needs_center = false;
        }
    }

    fn start_cursor(&self) -> (i32, i32) {
        match self.finite {
            Some((w, h)) => (w as i32 / 2, h as i32 / 2),
            None => (0, 0),
        }
    }

    fn cursor_move(&mut self, dx: i32, dy: i32) {
        let (x, y) = self.hover.unwrap_or_else(|| self.start_cursor());
        self.hover = Some((x.wrapping_add(dx), y.wrapping_add(dy)));
        self.follow_cursor();
    }

    fn follow_cursor(&mut self) {
        let Some((cx, cy)) = self.hover else {
            return;
        };
        if self.board_inner.width == 0 || self.board_inner.height == 0 {
            return;
        }
        let (cell_w, cell_h) = cell_size(self.scale);
        let cols = self.board_inner.width.div_ceil(cell_w) as i32;
        let rows = self.board_inner.height.div_ceil(cell_h) as i32;
        if cols <= 0 || rows <= 0 {
            return;
        }
        let margin_x = 3.min(((cols - 1) / 2).max(0));
        let margin_y = 3.min(((rows - 1) / 2).max(0));

        let left = cx.wrapping_sub(self.camera.0);
        if left < margin_x {
            self.camera.0 = self.camera.0.wrapping_sub(margin_x - left);
        }
        let right = self.camera.0.wrapping_add(cols - 1).wrapping_sub(cx);
        if right < margin_x {
            self.camera.0 = self.camera.0.wrapping_add(margin_x - right);
        }

        let top = cy.wrapping_sub(self.camera.1);
        if top < margin_y {
            self.camera.1 = self.camera.1.wrapping_sub(margin_y - top);
        }
        let bottom = self.camera.1.wrapping_add(rows - 1).wrapping_sub(cy);
        if bottom < margin_y {
            self.camera.1 = self.camera.1.wrapping_add(margin_y - bottom);
        }
    }

    fn apply_drag(&mut self, column: u16, row: u16) {
        let (cell_w, cell_h) = cell_size(self.scale);
        let (cw, ch) = (cell_w as i32, cell_h as i32);
        if let Some(drag) = self.dragging.as_mut() {
            drag.acc_x = drag
                .acc_x
                .wrapping_add(drag.last_col as i32 - column as i32);
            drag.acc_y = drag.acc_y.wrapping_add(drag.last_row as i32 - row as i32);
            drag.last_col = column;
            drag.last_row = row;

            let step_x = drag.acc_x / cw;
            let step_y = drag.acc_y / ch;
            drag.acc_x -= step_x * cw;
            drag.acc_y -= step_y * ch;

            self.camera.0 = self.camera.0.wrapping_add(step_x);
            self.camera.1 = self.camera.1.wrapping_add(step_y);
        }
    }
}

fn normalize_char(c: char) -> char {
    let lower = c.to_lowercase().next().unwrap_or(c);
    match lower {
        '\u{3}' => 'c',
        'й' => 'q',
        'ц' => 'w',
        'у' => 'e',
        'к' => 'r',
        'е' => 't',
        'н' => 'y',
        'г' => 'u',
        'ш' => 'i',
        'щ' => 'o',
        'з' => 'p',
        'х' => '[',
        'ъ' => ']',
        'ф' => 'a',
        'ы' => 's',
        'в' => 'd',
        'а' => 'f',
        'п' => 'g',
        'р' => 'h',
        'о' => 'j',
        'л' => 'k',
        'д' => 'l',
        'ж' => ';',
        'э' => '\'',
        'я' => 'z',
        'ч' => 'x',
        'с' => 'c',
        'м' => 'v',
        'и' => 'b',
        'т' => 'n',
        'ь' => 'm',
        'б' => ',',
        'ю' => '.',
        _ => lower,
    }
}

fn normalize_key_code(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Char(c) => KeyCode::Char(normalize_char(c)),
        other => other,
    }
}

fn get_cell_view(
    game: &Game,
    x: i32,
    y: i32,
    is_hover: bool,
    chord_hint: Option<bool>,
) -> (Option<&'static str>, char, Style, Option<Style>) {
    if !game.generated.contains(&(x, y)) {
        return (None, ' ', Style::default(), None);
    }
    let parity = (x as i64 + y as i64).rem_euclid(2) == 1;
    let is_revealed = game.revealed.contains(&(x, y));
    let is_flagged = game.flagged.contains(&(x, y));
    let is_mine = game.is_mine(x, y);

    let mut style = Style::default();
    if is_hover {
        style = style.bg(Color::Indexed(237));
    }
    if game.peer_cursor == Some((x, y)) {
        style = style.bg(Color::Indexed(54));
    }
    if let Some(ok) = chord_hint {
        style = style.bg(if ok {
            Color::Indexed(22)
        } else {
            Color::Indexed(88)
        });
    }

    if game.exploded == Some((x, y)) {
        return (
            Some("●"),
            ' ',
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
            None,
        );
    }

    let closed_fg = if parity {
        Color::Indexed(241)
    } else {
        Color::Indexed(238)
    };

    if is_flagged && !is_revealed {
        // Флаг рисуется поверх закрытой клетки: сама заливка `░` и её цвет
        // остаются как у обычной закрытой клетки, меняется только глиф.
        let fill_style = style.fg(closed_fg);
        if game.game_over && !is_mine {
            let glyph_style = style.fg(Color::Red).add_modifier(Modifier::BOLD);
            return (Some("✕"), '░', fill_style, Some(glyph_style));
        }
        let glyph_style = style.fg(Color::Yellow).add_modifier(Modifier::BOLD);
        return (Some("⚑"), '░', fill_style, Some(glyph_style));
    }

    if is_revealed {
        if is_mine {
            return (
                Some("●"),
                ' ',
                style.fg(Color::Red).add_modifier(Modifier::BOLD),
                None,
            );
        }
        let mines = game.count_mines(x, y);
        if mines == 0 {
            return (None, ' ', style, None);
        }
        if game.fog {
            if let Some((fx, fy)) = game.hover.or(game.last_click) {
                let distance = (x as i64 - fx as i64)
                    .abs()
                    .max((y as i64 - fy as i64).abs());
                if distance > 7 {
                    return (Some("·"), ' ', style.fg(Color::DarkGray), None);
                }
            }
        }
        let color = match mines {
            1 => Color::Blue,
            2 => Color::Green,
            3 => Color::Red,
            4 => Color::Indexed(18),
            5 => Color::Indexed(88),
            6 => Color::Cyan,
            7 => Color::White,
            _ => Color::Gray,
        };
        let glyph = NUM_GLYPHS[(mines.clamp(1, 8) - 1) as usize];
        return (
            Some(glyph),
            ' ',
            style.fg(color).add_modifier(Modifier::BOLD),
            None,
        );
    }

    if game.game_over && is_mine {
        return (
            Some("●"),
            ' ',
            style.fg(Color::Red).add_modifier(Modifier::BOLD),
            None,
        );
    }

    (None, '░', style.fg(closed_fg), None)
}

fn cell_at(game: &Game, column: u16, row: u16) -> Option<(i32, i32)> {
    let (cell_w, cell_h) = cell_size(game.scale);
    let inner = game.board_inner;
    let ix = column as i32 - inner.x as i32;
    let iy = row as i32 - inner.y as i32;
    if ix < 0 || iy < 0 || ix >= inner.width as i32 || iy >= inner.height as i32 {
        return None;
    }
    let gx = game.camera.0.wrapping_add(ix / cell_w as i32);
    let gy = game.camera.1.wrapping_add(iy / cell_h as i32);
    Some((gx, gy))
}

fn generated_cell_at(game: &Game, column: u16, row: u16) -> Option<(i32, i32)> {
    cell_at(game, column, row).filter(|&(gx, gy)| game.generated.contains(&(gx, gy)))
}

fn single_primary_action(game: &mut Game) {
    if game.game_over {
        return;
    }
    let Some((x, y)) = game.hover else {
        return;
    };
    if !game.generated.contains(&(x, y)) {
        return;
    }
    game.last_click = Some((x, y));
    if game.revealed.contains(&(x, y)) {
        if !game.no_chord && !game.is_mine(x, y) && game.count_mines(x, y) > 0 {
            game.chord(x, y);
        }
    } else {
        game.reveal(x, y);
    }
}

fn single_flag_action(game: &mut Game) {
    if game.game_over {
        return;
    }
    let Some((x, y)) = game.hover else {
        return;
    };
    if !game.generated.contains(&(x, y)) {
        return;
    }
    game.last_click = Some((x, y));
    game.toggle_flag(x, y);
}

fn resolve_action_key(code: KeyCode) -> Option<bool> {
    // Some(true) = primary (reveal/chord), Some(false) = flag.
    match code {
        KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Char('e') => Some(true),
        KeyCode::Char('f') => Some(false),
        _ => None,
    }
}

fn handle_key(game: &mut Game, key: KeyEvent) -> bool {
    if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return false;
    }
    let raw_ctrl_c = matches!(key.code, KeyCode::Char('\u{3}'));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL) || raw_ctrl_c;
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let code = normalize_key_code(key.code);

    match code {
        KeyCode::Char('c') if ctrl => return true,
        KeyCode::Char('q') | KeyCode::Esc => return true,
        KeyCode::Char('r') => {
            game.save_progress();
            *game = Game::new();
            return false;
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            game.zoom_in();
            return false;
        }
        KeyCode::Char('-') | KeyCode::Char('_') => {
            game.zoom_out();
            return false;
        }
        _ => {}
    }

    if game.game_over && code == KeyCode::Tab {
        game.popup_visible = !game.popup_visible;
        return false;
    }
    if game.game_over && game.popup_visible {
        match code {
            KeyCode::Char('a') | KeyCode::Left => game.view_character(-1),
            KeyCode::Char('d') | KeyCode::Right => game.view_character(1),
            KeyCode::Char('w') | KeyCode::Up => {
                game.art_scroll = game.art_scroll.saturating_sub(1);
            }
            KeyCode::Char('s') | KeyCode::Down => {
                game.art_scroll = (game.art_scroll + 1).min(game.art_max_scroll);
            }
            _ => {}
        }
        return false;
    }

    if let Some(primary) = resolve_action_key(code) {
        if primary {
            single_primary_action(game);
        } else {
            single_flag_action(game);
        }
        return false;
    }

    match code {
        KeyCode::Char('w')
        | KeyCode::Up
        | KeyCode::Char('s')
        | KeyCode::Down
        | KeyCode::Char('a')
        | KeyCode::Left
        | KeyCode::Char('d')
        | KeyCode::Right => {
            let step = if shift { FAST_STEP } else { 1 };
            match code {
                KeyCode::Char('w') | KeyCode::Up => {
                    if shift {
                        game.camera.1 = game.camera.1.wrapping_sub(step);
                    } else {
                        game.cursor_move(0, -step);
                    }
                }
                KeyCode::Char('s') | KeyCode::Down => {
                    if shift {
                        game.camera.1 = game.camera.1.wrapping_add(step);
                    } else {
                        game.cursor_move(0, step);
                    }
                }
                KeyCode::Char('a') | KeyCode::Left => {
                    if shift {
                        game.camera.0 = game.camera.0.wrapping_sub(step);
                    } else {
                        game.cursor_move(-step, 0);
                    }
                }
                KeyCode::Char('d') | KeyCode::Right => {
                    if shift {
                        game.camera.0 = game.camera.0.wrapping_add(step);
                    } else {
                        game.cursor_move(step, 0);
                    }
                }
                _ => {}
            }
            false
        }
        KeyCode::Char('c') | KeyCode::Home => {
            let target = game.safe_zone.unwrap_or_else(|| game.start_cursor());
            game.recenter(target);
            game.hover = Some(target);
            false
        }
        _ => false,
    }
}

fn release_press(game: &mut Game, button: MouseButton, cell: Option<(i32, i32)>) {
    if let Some((px, py, pb)) = game.pressed {
        if pb == button {
            game.pressed = None;
            if cell == Some((px, py)) {
                game.chord(px, py);
            }
        }
    }
}

fn handle_mouse(game: &mut Game, me: MouseEvent) {
    let raw_cell = cell_at(game, me.column, me.row);
    let cell = generated_cell_at(game, me.column, me.row);
    let takes_cursor = matches!(
        me.kind,
        MouseEventKind::Moved | MouseEventKind::Down(_) | MouseEventKind::Drag(_)
    );
    if takes_cursor {
        if let Some(pos) = raw_cell {
            game.hover = Some(pos);
        }
    }

    match me.kind {
        MouseEventKind::ScrollUp => {
            if me.modifiers.contains(KeyModifiers::CONTROL) {
                game.zoom_in();
            } else if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_sub(SCROLL_STEP);
            }
            return;
        }
        MouseEventKind::ScrollDown => {
            if me.modifiers.contains(KeyModifiers::CONTROL) {
                game.zoom_out();
            } else if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_add(SCROLL_STEP);
            }
            return;
        }
        MouseEventKind::ScrollLeft => {
            game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            return;
        }
        MouseEventKind::ScrollRight => {
            game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            return;
        }
        MouseEventKind::Down(MouseButton::Middle) => {
            game.dragging = Some(Drag::new(me.column, me.row));
            game.pressed = None;
            return;
        }
        MouseEventKind::Up(MouseButton::Middle) => {
            game.dragging = None;
            return;
        }
        MouseEventKind::Drag(MouseButton::Middle) => {
            game.apply_drag(me.column, me.row);
            if let Some(pos) = cell_at(game, me.column, me.row) {
                game.hover = Some(pos);
            }
            return;
        }
        _ => {}
    }

    if game.game_over {
        game.pressed = None;
        return;
    }

    match me.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((gx, gy)) = cell {
                game.last_click = Some((gx, gy));
                if game.revealed.contains(&(gx, gy)) {
                    if !game.no_chord && !game.is_mine(gx, gy) && game.count_mines(gx, gy) > 0 {
                        game.pressed = Some((gx, gy, MouseButton::Left));
                    }
                } else {
                    game.reveal(gx, gy);
                }
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            release_press(game, MouseButton::Left, cell);
        }
        MouseEventKind::Down(MouseButton::Right) => {
            if let Some((gx, gy)) = cell {
                game.last_click = Some((gx, gy));
                if game.revealed.contains(&(gx, gy)) {
                    if !game.no_chord && !game.is_mine(gx, gy) && game.count_mines(gx, gy) > 0 {
                        game.pressed = Some((gx, gy, MouseButton::Right));
                    }
                } else {
                    game.toggle_flag(gx, gy);
                }
            }
        }
        MouseEventKind::Up(MouseButton::Right) => {
            release_press(game, MouseButton::Right, cell);
        }
        _ => {}
    }
}

fn draw_ui(f: &mut Frame, game: &mut Game) {
    let area = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    let mut status_spans = vec![
        Span::styled(" ⚑ ", Style::default().fg(Color::Yellow)),
        Span::styled(
            format!("{}", game.flagged.len()),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(" открыто: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("{}", game.revealed.len()),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(" рекорд: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("{}", game.best),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(" всего: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("{}", game.total_opened),
            Style::default().fg(Color::Cyan),
        ),
        Span::raw("  "),
        Span::styled(" камера: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("({}, {})", game.camera.0, game.camera.1),
            Style::default().fg(Color::Cyan),
        ),
    ];
    if let Some(remaining) = game.remaining_safe() {
        status_spans.push(Span::raw("  "));
        status_spans.push(Span::styled(
            " осталось: ",
            Style::default().fg(Color::DarkGray),
        ));
        status_spans.push(Span::styled(
            format!("{}", remaining),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(mines) = game.total_mines() {
        status_spans.push(Span::raw("  "));
        status_spans.push(Span::styled(" мин: ", Style::default().fg(Color::DarkGray)));
        status_spans.push(Span::styled(
            format!("{}", mines),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    }
    status_spans.push(Span::raw("  "));
    if game.time_limit > 0 {
        let remaining = game.remaining_secs().unwrap_or(0);
        let blink_on = game
            .started_at
            .map(|at| (at.elapsed().as_millis() / 250) % 2 == 0)
            .unwrap_or(true);
        let color = if remaining <= 15 && game.started_at.is_some() {
            if blink_on {
                Color::Red
            } else {
                Color::DarkGray
            }
        } else {
            Color::Yellow
        };
        status_spans.push(Span::styled(
            format!("⏱ {}", format_mmss(remaining)),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    } else {
        status_spans.push(Span::styled(
            format!("⏱ {}", format_mmss(game.elapsed_secs() as u64)),
            Style::default().fg(Color::Cyan),
        ));
    }
    if let Some((opened, total)) = game.peer_progress {
        let percent = opened.saturating_mul(100).checked_div(total).unwrap_or(0);
        status_spans.push(Span::raw("  "));
        status_spans.push(Span::styled(
            " Соперник: ",
            Style::default().fg(Color::DarkGray),
        ));
        status_spans.push(Span::styled(
            format!("{}% ({}/{})", percent, opened, total),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(status_spans)), chunks[0]);

    let block = Block::bordered()
        .title(" MINESWEEPER ")
        .title_alignment(Alignment::Center)
        .border_style(Style::default().fg(Color::DarkGray));
    let inner = block.inner(chunks[1]);
    game.board_inner = inner;
    game.center_start_if_needed();
    f.render_widget(block, chunks[1]);

    let chord_cells: HashSet<(i32, i32)> = if !game.no_chord {
        if let Some((px, py, _)) = game.pressed {
            if game.revealed.contains(&(px, py)) && !game.is_mine(px, py) {
                let (_, _, closed) = game.chord_neighbors(px, py);
                closed.into_iter().collect()
            } else {
                HashSet::new()
            }
        } else {
            HashSet::new()
        }
    } else {
        HashSet::new()
    };

    let chord_ok = if !game.no_chord {
        if let Some((px, py, _)) = game.pressed {
            if game.revealed.contains(&(px, py)) && !game.is_mine(px, py) {
                let (mines, flags, _) = game.chord_neighbors(px, py);
                Some(flags == mines)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let (cell_w, cell_h) = cell_size(game.scale);
    let glyph_row = if cell_h <= 2 { 0 } else { cell_h / 2 };
    let left_pad = (cell_w as usize - 1) / 2;

    let mut lines = Vec::with_capacity(inner.height as usize);
    for sy in 0..inner.height {
        let cy = (sy / cell_h) as i32;
        let sub_y = sy % cell_h;
        let gy = game.camera.1.wrapping_add(cy);
        let mut spans = Vec::new();
        let mut sx = 0u16;
        while sx < inner.width {
            let col_in_cell = sx % cell_w;
            let seg_w = (cell_w - col_in_cell).min(inner.width - sx);
            let cx = (sx / cell_w) as i32;
            let gx = game.camera.0.wrapping_add(cx);
            let is_hover = game.hover == Some((gx, gy));
            let hint = if chord_cells.contains(&(gx, gy)) {
                chord_ok
            } else {
                None
            };
            let (glyph, fill, style, glyph_style) = get_cell_view(game, gx, gy, is_hover, hint);
            let fill_run = |n: usize| {
                if fill == '░' {
                    SHADE[n]
                } else {
                    BLANK[n]
                }
            };

            let glyph_pos = left_pad as u16;
            let mut rendered_glyph = false;
            if sub_y == glyph_row && col_in_cell == 0 {
                if let Some(g) = glyph {
                    if glyph_pos < seg_w {
                        let before = glyph_pos as usize;
                        if before > 0 {
                            spans.push(Span::styled(fill_run(before), style));
                        }
                        spans.push(Span::styled(g, glyph_style.unwrap_or(style)));
                        let after = seg_w as usize - before - 1;
                        if after > 0 {
                            spans.push(Span::styled(fill_run(after), style));
                        }
                        rendered_glyph = true;
                    }
                }
            }
            if !rendered_glyph {
                spans.push(Span::styled(fill_run(seg_w as usize), style));
            }
            sx += seg_w;
        }
        lines.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(Text::from(lines)), inner);

    let help = Paragraph::new(
        " WASD: курсор | Shift+WASD: камера | Space/e: открыть/аккорд | f: флаг | +/-: зум | c: центр | m: меню | q: выход ",
    )
    .style(Style::default().fg(Color::DarkGray));
    f.render_widget(help, chunks[2]);

    if game.game_over && game.popup_visible {
        render_game_over(f, game, area);
    }
}

fn render_game_over(f: &mut Frame, game: &mut Game, screen: Rect) {
    if screen.width == 0 || screen.height == 0 {
        return;
    }
    let popup_w = screen.width.saturating_sub(2).clamp(1, 100);
    let popup_h = screen.height.saturating_sub(2).clamp(1, 34);

    if popup_w < 24 || popup_h < 8 {
        let tiny = Rect::new(screen.x, screen.y, screen.width, screen.height);
        f.render_widget(Clear, tiny);
        let bg_style = Style::default().bg(POPUP_BG);
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" GAME OVER ")
            .border_style(Style::default().fg(Color::Red))
            .style(bg_style);
        let inner = block.inner(tiny);
        f.render_widget(block, tiny);
        let text = format!(
            "открыто: {}\nрекорд: {}\nвсего: {}\n[r] рестарт\n[q] выход",
            game.revealed.len(),
            game.best,
            game.total_opened
        );
        f.render_widget(Paragraph::new(text).style(bg_style), inner);
        return;
    }

    let x = screen.x + (screen.width - popup_w) / 2;
    let y = screen.y + (screen.height - popup_h) / 2;
    let popup_area = Rect::new(x, y, popup_w, popup_h);

    f.render_widget(Clear, popup_area);
    let bg_style = Style::default().bg(POPUP_BG);
    let border = Block::default()
        .borders(Borders::ALL)
        .title(" GAME OVER ")
        .title_alignment(Alignment::Center)
        .border_style(Style::default().fg(Color::Red))
        .style(bg_style);
    let inner = border.inner(popup_area);
    f.render_widget(border, popup_area);

    let bg_fill: Vec<Line> = (0..inner.height)
        .map(|_| Line::from(Span::styled(" ".repeat(inner.width as usize), bg_style)))
        .collect();
    f.render_widget(Paragraph::new(Text::from(bg_fill)), inner);

    if inner.width == 0 || inner.height == 0 || CHARACTERS.is_empty() {
        return;
    }

    let idx = game.viewed_idx.min(CHARACTERS.len() - 1);
    let ch = &CHARACTERS[idx];
    let unlocked = arts::is_unlocked(idx, game.best, game.total_opened);

    let fox_lines: Vec<String> = arts::FOX.lines().map(|l| l.to_string()).collect();

    let selected_lines: Vec<String> = if unlocked {
        ch.art.lines().map(|l| l.to_string()).collect()
    } else {
        vec![
            String::new(),
            "   ???   ".to_string(),
            String::new(),
            " заблокировано ".to_string(),
            format!(" {} ", arts::unlock_label(ch.unlock)),
        ]
    };
    let selected_w = selected_lines.iter().map(|l| l.width()).max().unwrap_or(0);

    let gap: u16 = 2;
    let min_right: u16 = 26;
    let max_art_w = inner.width.saturating_sub(min_right + gap);
    let selected_too_wide = (selected_w as u16) > max_art_w;
    let compact = inner.width < 58 || inner.height < 8 || selected_too_wide;

    let (display_lines, compact_active) = if compact {
        (fox_lines, true)
    } else {
        (selected_lines, false)
    };
    let display_w = display_lines.iter().map(|l| l.width()).max().unwrap_or(0);

    let max_scroll = display_lines.len().saturating_sub(inner.height as usize);
    game.art_max_scroll = max_scroll;
    if game.art_scroll > max_scroll {
        game.art_scroll = max_scroll;
    }

    let show_art = inner.width >= 56;
    let art_w_alloc = if show_art {
        (display_w as u16)
            .min(inner.width.saturating_sub(min_right + gap))
            .min(inner.width)
    } else {
        0
    };

    let right_area = if show_art && art_w_alloc > 0 {
        let art_area = Rect::new(inner.x, inner.y, art_w_alloc, inner.height);
        let right_w = inner.width.saturating_sub(art_w_alloc + gap);
        let right_area = Rect::new(inner.x + art_w_alloc + gap, inner.y, right_w, inner.height);

        let art_fg = if unlocked {
            Color::Indexed(252)
        } else {
            Color::Indexed(244)
        };
        let art_lines: Vec<Line> = display_lines
            .iter()
            .skip(game.art_scroll)
            .take(inner.height as usize)
            .map(|l| {
                Line::from(Span::styled(
                    l.clone(),
                    Style::default().fg(art_fg).bg(POPUP_BG),
                ))
            })
            .collect();
        let art_para = Paragraph::new(Text::from(art_lines)).style(bg_style);
        f.render_widget(art_para, art_area);
        right_area
    } else {
        inner
    };

    let mut info: Vec<Line> = Vec::new();
    let name_style = Style::default()
        .fg(Color::Cyan)
        .bg(POPUP_BG)
        .add_modifier(Modifier::BOLD);
    if unlocked {
        info.push(Line::from(Span::styled(
            format!(" {}", ch.name),
            name_style,
        )));
    } else {
        info.push(Line::from(Span::styled(" ???", name_style.fg(Color::Gray))));
    }

    if let Some(new_idx) = game.new_unlock.filter(|&i| i < CHARACTERS.len()) {
        let suffix = if game.viewed_idx == new_idx {
            ""
        } else {
            " (листай ←/→)"
        };
        info.push(Line::from(Span::styled(
            format!(
                " ★ Новый персонаж открыт: {}!{}",
                CHARACTERS[new_idx].name, suffix
            ),
            Style::default()
                .fg(Color::Yellow)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        )));
    }

    if unlocked {
        info.push(Line::from(Span::styled(
            format!(" «{}»", ch.quote),
            Style::default().fg(Color::White).bg(POPUP_BG),
        )));
    } else {
        info.push(Line::from(Span::styled(
            format!(" условие: {}", arts::unlock_label(ch.unlock)),
            Style::default().fg(Color::DarkGray).bg(POPUP_BG),
        )));
    }

    if let Some(note) = &game.result_note {
        info.push(Line::from(Span::styled(
            format!(" {}", note),
            Style::default()
                .fg(Color::Yellow)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        )));
    } else if let Some(note) = &game.net_note {
        info.push(Line::from(Span::styled(
            format!(" {}", note),
            Style::default()
                .fg(Color::Yellow)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        )));
    }

    let stat_style = Style::default().fg(Color::DarkGray).bg(POPUP_BG);
    info.push(Line::from(Span::styled(
        format!(
            " персонажи: {}/{}",
            arts::unlocked_count(game.best, game.total_opened),
            CHARACTERS.len()
        ),
        stat_style,
    )));

    info.push(Line::from(""));

    let val_style = Style::default()
        .fg(Color::White)
        .bg(POPUP_BG)
        .add_modifier(Modifier::BOLD);
    info.push(Line::from(vec![
        Span::styled(" открыто: ", stat_style),
        Span::styled(format!("{}", game.revealed.len()), val_style),
    ]));
    info.push(Line::from(vec![
        Span::styled(" рекорд:  ", stat_style),
        Span::styled(
            format!("{}", game.best),
            Style::default()
                .fg(Color::Green)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    info.push(Line::from(vec![
        Span::styled(" всего:   ", stat_style),
        Span::styled(
            format!("{}", game.total_opened),
            Style::default()
                .fg(Color::Cyan)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        ),
    ]));

    info.push(Line::from(""));

    if let Some((_, unlock, _)) = arts::next_locked(game.best, game.total_opened) {
        info.push(Line::from(Span::styled(
            format!(" след.: ??? ({})", arts::unlock_label(unlock)),
            stat_style,
        )));
    } else {
        info.push(Line::from(Span::styled(
            " все персонажи открыты!",
            Style::default()
                .fg(Color::Green)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        )));
    }

    info.push(Line::from(vec![
        Span::styled(
            format!(" [ {} / {} ] ", idx + 1, CHARACTERS.len()),
            Style::default()
                .fg(Color::Yellow)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("←/→ или A/D: листать", stat_style),
    ]));

    if game.art_max_scroll > 0 {
        info.push(Line::from(Span::styled(" ↑/↓: прокрутка арта", stat_style)));
    }
    if compact_active && idx != 0 {
        info.push(Line::from(Span::styled(" компактный арт: FOX", stat_style)));
    }

    info.push(Line::from(""));
    let controls = if game.track_progress {
        " [Tab] поле  [r] заново  [m] меню  [q] выход"
    } else if game.net_note.is_some() || game.result_note.is_some() {
        " [m] меню   [r] новый матч (хост)   [q] выход"
    } else {
        " [Tab] поле   [r] заново   [m] меню   [q] выход"
    };
    info.push(Line::from(Span::styled(controls, stat_style)));

    let right_para = Paragraph::new(Text::from(info))
        .style(bg_style)
        .wrap(Wrap { trim: false });
    f.render_widget(right_para, right_area);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Menu,
    HostSetup,
    JoinInput,
    Lobby,
    Playing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Host,
    Client,
}

const SIZES: [(u16, u16); 3] = [(16, 12), (24, 16), (32, 24)];
const DENSITIES: [u8; 4] = [10, 15, 20, 25];
const TIME_LIMITS: [u32; 3] = [0, 60, 120];

struct HostOptions {
    mode: NetMode,
    field_idx: usize, // 0 = infinite, 1..=3 = SIZES[idx - 1]
    density_idx: usize,
    hard_mode: bool,
    time_idx: usize,
    focus: usize,
}

impl HostOptions {
    fn new() -> Self {
        Self {
            mode: NetMode::Duel,
            field_idx: 2,
            density_idx: 1,
            hard_mode: false,
            time_idx: 0,
            focus: 0,
        }
    }

    fn adjust(&mut self, delta: isize) {
        match self.focus {
            0 => {
                self.mode = if self.mode == NetMode::Duel {
                    NetMode::Coop
                } else {
                    NetMode::Duel
                };
                if self.mode == NetMode::Duel && self.field_idx == 0 {
                    self.field_idx = 2;
                }
            }
            1 => {
                if self.mode == NetMode::Duel {
                    let cur = self.field_idx.max(1);
                    self.field_idx = (((cur as isize - 1 + delta).rem_euclid(3)) + 1) as usize;
                } else {
                    self.field_idx = (self.field_idx as isize + delta).rem_euclid(4) as usize;
                }
            }
            2 => {
                self.density_idx = (self.density_idx as isize + delta)
                    .rem_euclid(DENSITIES.len() as isize)
                    as usize;
            }
            3 => {
                if delta != 0 {
                    self.hard_mode = !self.hard_mode;
                }
            }
            4 => {
                self.time_idx = (self.time_idx as isize + delta)
                    .rem_euclid(TIME_LIMITS.len() as isize)
                    as usize;
            }
            _ => {}
        }
    }

    fn mode_label(&self) -> &'static str {
        self.mode.title()
    }

    fn field_label(&self) -> String {
        if self.mode == NetMode::Coop && self.field_idx == 0 {
            "Бесконечное (островок)".to_string()
        } else {
            let idx = self.field_idx.max(1) - 1;
            let (w, h) = SIZES[idx.min(SIZES.len() - 1)];
            format!("{}×{}", w, h)
        }
    }

    fn density_label(&self) -> String {
        format!("{}%", DENSITIES[self.density_idx])
    }

    fn hard_label(&self) -> &'static str {
        if self.hard_mode {
            "Хард (без 3×3 безопасности)"
        } else {
            "Обычный"
        }
    }

    fn time_label(&self) -> String {
        let secs = TIME_LIMITS[self.time_idx];
        if secs == 0 {
            "без таймера".to_string()
        } else {
            format!("{} сек", secs)
        }
    }

    fn config(&self, seed: u64) -> MatchConfig {
        let idx = self.field_idx.max(1) - 1;
        let (width, height) = if self.mode == NetMode::Coop && self.field_idx == 0 {
            SIZES[1]
        } else {
            SIZES[idx.min(SIZES.len() - 1)]
        };
        MatchConfig {
            seed,
            mode: self.mode,
            infinite: self.mode == NetMode::Coop && self.field_idx == 0,
            width,
            height,
            density: DENSITIES[self.density_idx],
            hard_mode: self.hard_mode,
            time_limit: TIME_LIMITS[self.time_idx],
        }
    }
}

const SINGLE_SIZES: [(u16, u16); 3] = [(9, 9), (16, 16), (30, 16)];
const SINGLE_DENSITIES: [(u8, &str); 3] = [(12, "Лёгкая"), (15, "Обычная"), (20, "Сложная")];
const SINGLE_TIMES: [u32; 3] = [0, 180, 300];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SingleMode {
    Infinite,
    Finite,
}

#[derive(Clone, Copy, Debug)]
struct SingleOptions {
    mode: SingleMode,
    size_idx: usize,
    density_idx: usize,
    no_chord: bool,
    no_flags: bool,
    fog: bool,
    time_idx: usize,
}

impl SingleOptions {
    fn new() -> Self {
        Self {
            mode: SingleMode::Infinite,
            size_idx: 1,
            density_idx: 1,
            no_chord: false,
            no_flags: false,
            fog: false,
            time_idx: 0,
        }
    }

    fn size(&self) -> (u16, u16) {
        SINGLE_SIZES[self.size_idx.min(SINGLE_SIZES.len() - 1)]
    }

    fn density(&self) -> u8 {
        SINGLE_DENSITIES[self.density_idx.min(SINGLE_DENSITIES.len() - 1)].0
    }

    fn time_limit(&self) -> u32 {
        SINGLE_TIMES[self.time_idx.min(SINGLE_TIMES.len() - 1)]
    }
}

struct NetState {
    role: Role,
    config: MatchConfig,
    conn: NetConn,
    match_started: Instant,
    finished: bool,
    sent_lose: bool,
    last_cursor_sent: Option<(i32, i32)>,
    last_cursor_at: Option<Instant>,
}

impl NetState {
    fn new(role: Role, config: MatchConfig, conn: NetConn) -> Self {
        Self {
            role,
            config,
            conn,
            match_started: Instant::now(),
            finished: false,
            sent_lose: false,
            last_cursor_sent: None,
            last_cursor_at: None,
        }
    }

    fn reset_match(&mut self, config: MatchConfig) {
        self.config = config;
        self.match_started = Instant::now();
        self.finished = false;
        self.sent_lose = false;
        self.last_cursor_sent = None;
        self.last_cursor_at = None;
    }

    fn send(&mut self, msg: NetMsg) {
        self.conn.send(&msg);
        self.conn.flush();
    }
}

struct App {
    screen: Screen,
    menu_sel: usize,
    single_opts: SingleOptions,
    menu_hitboxes: Vec<(Rect, usize)>,
    host_opts: HostOptions,
    host_config: Option<MatchConfig>,
    listener: Option<TcpListener>,
    listen_port: u16,
    lan_ip: String,
    join_input: String,
    join_error: Option<String>,
    discovery: Option<DiscoveryClient>,
    discovered: Vec<DiscoveredHost>,
    discovered_sel: usize,
    host_discovery: Option<HostDiscovery>,
    game: Game,
    net: Option<NetState>,
    last_timer_tick: u64,
    last_timer_redraw: Instant,
    quit_requested: bool,
}

impl App {
    fn new() -> Self {
        Self {
            screen: Screen::Menu,
            menu_sel: 0,
            single_opts: SingleOptions::new(),
            menu_hitboxes: Vec::new(),
            host_opts: HostOptions::new(),
            host_config: None,
            listener: None,
            listen_port: 0,
            lan_ip: "127.0.0.1".to_string(),
            join_input: String::new(),
            join_error: None,
            discovery: None,
            discovered: Vec::new(),
            discovered_sel: 0,
            host_discovery: None,
            game: Game::new(),
            net: None,
            last_timer_tick: 0,
            last_timer_redraw: Instant::now(),
            quit_requested: false,
        }
    }

    fn network_active(&self) -> bool {
        self.listener.is_some()
            || self.net.is_some()
            || self.discovery.is_some()
            || self.host_discovery.is_some()
    }

    fn close_connection(&mut self) {
        if let Some(net) = self.net.as_mut() {
            net.conn.close();
        }
    }

    fn leave_to_menu(&mut self) {
        self.close_connection();
        self.net = None;
        self.listener = None;
        self.host_discovery = None;
        self.discovery = None;
        self.discovered.clear();
        self.discovered_sel = 0;
        self.host_config = None;
        self.join_error = None;
        self.join_input.clear();
        self.screen = Screen::Menu;
    }

    fn start_single(&mut self) {
        self.close_connection();
        self.net = None;
        self.listener = None;
        self.host_discovery = None;
        self.discovery = None;
        self.discovered.clear();
        self.discovered_sel = 0;
        self.game = new_single_game(&self.single_opts);
        self.last_timer_tick = 0;
        self.last_timer_redraw = Instant::now();
        self.screen = Screen::Playing;
    }

    fn start_host_lobby(&mut self) -> Result<(), String> {
        let listener = TcpListener::bind("0.0.0.0:7777")
            .or_else(|_| TcpListener::bind("0.0.0.0:0"))
            .map_err(|e| format!("не удалось открыть порт: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("ошибка сокета: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("ошибка адреса: {e}"))?
            .port();
        self.listen_port = port;
        self.lan_ip = net::detect_lan_ip()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        self.listener = Some(listener);
        self.host_config = Some(self.host_opts.config(random_seed()));
        self.host_discovery = HostDiscovery::new(self.listen_port).ok();
        self.discovery = None;
        self.discovered.clear();
        self.discovered_sel = 0;
        self.join_error = None;
        self.screen = Screen::Lobby;
        Ok(())
    }

    fn start_join_search(&mut self) {
        self.join_input.clear();
        self.join_error = None;
        self.discovered.clear();
        self.discovered_sel = 0;
        self.discovery = DiscoveryClient::new().ok();
        self.screen = Screen::JoinInput;
    }

    fn try_join(&mut self) {
        let target = join_target(&self.join_input, &self.discovered, self.discovered_sel);
        match join_host(&target) {
            Ok((conn, config)) => {
                self.game = new_match_game(&config);
                self.net = Some(NetState::new(Role::Client, config, conn));
                self.join_error = None;
                self.join_input.clear();
                self.discovery = None;
                self.discovered.clear();
                self.discovered_sel = 0;
                self.last_timer_tick = 0;
                self.screen = Screen::Playing;
            }
            Err(err) => {
                self.join_error = Some(err);
            }
        }
    }

    fn pump_network(&mut self) -> bool {
        let mut dirty = false;
        if self.screen == Screen::Lobby {
            if let Some(host_disc) = self.host_discovery.as_ref() {
                host_disc.poll();
            }
        }
        if self.screen == Screen::JoinInput {
            let now = Instant::now();
            let update = if let Some(disc) = self.discovery.as_mut() {
                if disc.tick(now) {
                    Some(disc.hosts().to_vec())
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(hosts) = update {
                self.discovered = hosts;
                if self.discovered_sel >= self.discovered.len() {
                    self.discovered_sel = self.discovered.len().saturating_sub(1);
                }
                dirty = true;
            }
        }
        if self.screen == Screen::Lobby {
            let accepted = if let Some(listener) = self.listener.as_ref() {
                match listener.accept() {
                    Ok((stream, _)) => Some(stream),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => None,
                    Err(_) => None,
                }
            } else {
                None
            };
            if let Some(stream) = accepted {
                if let Ok(mut conn) = NetConn::new(stream) {
                    if let Some(config) = self.host_config.clone() {
                        conn.send(&NetMsg::Start(config.clone()));
                        conn.flush();
                        self.listener = None;
                        self.host_config = None;
                        self.game = new_match_game(&config);
                        self.net = Some(NetState::new(Role::Host, config, conn));
                        self.last_timer_tick = 0;
                        self.join_error = None;
                        self.screen = Screen::Playing;
                        dirty = true;
                    }
                }
            }
            if self.screen == Screen::Lobby {
                return dirty;
            }
        }

        let mut messages = Vec::new();
        let mut disconnected = false;
        if let Some(net) = self.net.as_mut() {
            messages = net.conn.poll();
            disconnected = net.conn.is_disconnected();
        }
        for msg in messages {
            self.handle_net_msg(msg);
            dirty = true;
        }
        if disconnected && self.net.as_ref().map(|n| !n.finished).unwrap_or(false) {
            self.handle_peer_left();
            dirty = true;
        }

        if self.screen == Screen::Playing {
            if !self.game.game_over && self.game.started_at.is_some() {
                if self.game.time_limit > 0 {
                    if self.last_timer_redraw.elapsed() >= Duration::from_millis(200) {
                        self.last_timer_redraw = Instant::now();
                        dirty = true;
                    }
                } else {
                    let elapsed = self.game.elapsed_secs() as u64;
                    if elapsed != self.last_timer_tick {
                        self.last_timer_tick = elapsed;
                        dirty = true;
                    }
                }
            }
            let mut send_cursor = None;
            if let Some(net) = self.net.as_mut() {
                if !net.finished && !self.game.game_over {
                    if let Some((hx, hy)) = self.game.hover {
                        if net.last_cursor_sent != Some((hx, hy)) {
                            let now = Instant::now();
                            let due = net
                                .last_cursor_at
                                .map(|t| now.duration_since(t) >= Duration::from_millis(50))
                                .unwrap_or(true);
                            if due {
                                net.last_cursor_sent = Some((hx, hy));
                                net.last_cursor_at = Some(now);
                                send_cursor = Some((hx, hy));
                            }
                        }
                    }
                }
                if let Some((hx, hy)) = send_cursor {
                    net.send(NetMsg::Cursor { x: hx, y: hy });
                }
                net.conn.flush();
            }
            let timeout_due =
                self.game.time_limit > 0 && !self.game.game_over && self.game.time_expired();
            if timeout_due {
                if self.net.is_some() {
                    if self.net.as_ref().map(|n| !n.finished).unwrap_or(false) {
                        self.handle_timeout();
                    }
                } else {
                    self.game.finish_time_up();
                }
                if self.game.game_over {
                    dirty = true;
                }
            }
        }
        dirty
    }

    fn handle_net_msg(&mut self, msg: NetMsg) {
        if let NetMsg::Start(config) = msg {
            if self.net.as_ref().map(|n| n.role) == Some(Role::Client) {
                if let Some(net) = self.net.as_mut() {
                    net.reset_match(config.clone());
                }
                self.game = new_match_game(&config);
                self.screen = Screen::Playing;
                self.last_timer_tick = 0;
            }
            return;
        }
        if matches!(msg, NetMsg::Quit) {
            self.handle_peer_left();
            return;
        }
        let Some(role) = self.net.as_ref().map(|n| n.role) else {
            return;
        };
        let Some(mode) = self.net.as_ref().map(|n| n.config.mode) else {
            return;
        };
        let Some(net) = self.net.as_mut() else {
            return;
        };
        let game = &mut self.game;
        match (role, mode) {
            (_, NetMode::Duel) => match msg {
                NetMsg::Progress { opened, total } => {
                    game.peer_progress = Some((opened, total));
                }
                NetMsg::DuelWin => {
                    if !net.finished {
                        net.finished = true;
                        game.game_over = true;
                        game.popup_visible = true;
                        game.pressed = None;
                        game.net_note = Some(format!(
                            "Поражение: соперник открыл всё первым. Время: {:.1}с",
                            net.match_started.elapsed().as_secs_f64()
                        ));
                    }
                }
                NetMsg::DuelLose { x, y } => {
                    if !net.finished {
                        net.finished = true;
                        game.game_over = true;
                        game.popup_visible = true;
                        game.pressed = None;
                        game.net_note = Some(format!(
                            "Победа! Соперник подорвался на мине ({}, {}). Время: {:.1}с",
                            x,
                            y,
                            net.match_started.elapsed().as_secs_f64()
                        ));
                    }
                }
                NetMsg::Timeout => {
                    if !net.finished {
                        net.finished = true;
                        game.game_over = true;
                        game.popup_visible = true;
                        game.net_note = Some("Победа: соперник провалил таймер".to_string());
                    }
                }
                NetMsg::Cursor { x, y } => game.peer_cursor = Some((x, y)),
                _ => {}
            },
            (Role::Host, NetMode::Coop) => match msg {
                NetMsg::ReqReveal { x, y } => coop_host_apply_reveal(game, net, x, y, false),
                NetMsg::ReqSetFlag { x, y } => coop_host_flag(game, net, x, y),
                NetMsg::ReqChord { x, y } => coop_host_apply_chord(game, net, x, y, false),
                NetMsg::Cursor { x, y } => game.peer_cursor = Some((x, y)),
                _ => {}
            },
            (Role::Client, NetMode::Coop) => match msg {
                NetMsg::SafeZone { x, y } => game.apply_remote_safe_zone(x, y),
                NetMsg::Reveal { x, y } => game.apply_remote_reveal(x, y),
                NetMsg::SetFlag { x, y, flag } => game.apply_remote_set_flag(x, y, flag),
                NetMsg::Chord { .. } => {}
                NetMsg::Explode { by_host, x, y } => {
                    let note = if by_host {
                        "Напарник наступил на мину"
                    } else {
                        "Ты наступил на мину"
                    };
                    game.force_explode(x, y, Some(note.to_string()));
                    net.finished = true;
                }
                NetMsg::Timeout => {
                    game.game_over = true;
                    game.popup_visible = true;
                    game.pressed = None;
                    game.net_note = Some("Время вышло".to_string());
                    net.finished = true;
                }
                NetMsg::Cursor { x, y } => game.peer_cursor = Some((x, y)),
                _ => {}
            },
        }
    }

    fn handle_timeout(&mut self) {
        let Some(role) = self.net.as_ref().map(|n| n.role) else {
            return;
        };
        let Some(mode) = self.net.as_ref().map(|n| n.config.mode) else {
            return;
        };
        if self.net.as_ref().map(|n| n.finished).unwrap_or(true) || self.game.game_over {
            return;
        }
        if mode == NetMode::Coop && role == Role::Client {
            return;
        }
        let elapsed = self
            .net
            .as_ref()
            .map(|n| n.match_started.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        if let Some(net) = self.net.as_mut() {
            net.finished = true;
            match mode {
                NetMode::Coop => {
                    net.send(NetMsg::Timeout);
                    self.game.game_over = true;
                    self.game.popup_visible = true;
                    self.game.pressed = None;
                    self.game.net_note = Some("Время вышло".to_string());
                }
                NetMode::Duel => {
                    net.sent_lose = true;
                    net.send(NetMsg::Timeout);
                    self.game.game_over = true;
                    self.game.popup_visible = true;
                    self.game.pressed = None;
                    self.game.net_note =
                        Some(format!("Поражение: время вышло. Время: {:.1}с", elapsed));
                }
            }
        }
    }

    fn handle_peer_left(&mut self) {
        let Some(net) = self.net.as_mut() else {
            return;
        };
        net.conn.close();
        if !net.finished {
            net.finished = true;
            let note = if net.config.mode == NetMode::Duel {
                "Соперник отключился"
            } else {
                "Напарник отключился"
            };
            self.game.game_over = true;
            self.game.popup_visible = true;
            self.game.pressed = None;
            self.game.net_note = Some(note.to_string());
        }
    }

    fn restart_host_match(&mut self) {
        let config = if let Some(net) = self.net.as_mut() {
            if net.role == Role::Host && net.finished && !net.conn.is_disconnected() {
                let mut cfg = net.config.clone();
                cfg.seed = random_seed();
                net.reset_match(cfg.clone());
                net.send(NetMsg::Start(cfg.clone()));
                Some(cfg)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cfg) = config {
            self.game = new_match_game(&cfg);
            self.last_timer_tick = 0;
        }
    }
}

fn new_match_game(config: &MatchConfig) -> Game {
    let path = save_path();
    let progress = load_with_migration(&path, &legacy_save_paths());
    Game::with_match_config(config.seed, progress, path, config)
}

fn new_single_game(opts: &SingleOptions) -> Game {
    let path = save_path();
    let progress = load_with_migration(&path, &legacy_save_paths());
    let mut game = Game::with_progress_at(random_seed(), progress, path);
    let finite = if opts.mode == SingleMode::Finite {
        let (w, h) = opts.size();
        Some((w, h))
    } else {
        None
    };
    game.finite = finite;
    game.generated = initial_generated(finite);
    game.density = opts.density();
    game.time_limit = opts.time_limit();
    game.no_chord = opts.no_chord;
    game.no_flags = opts.no_flags;
    game.fog = opts.fog;
    game.track_progress = true;
    game.started_at = None;
    game.needs_center = true;
    game.hover = Some(game.start_cursor());
    game
}

fn join_host(addr_text: &str) -> Result<(NetConn, MatchConfig), String> {
    let addr = net::parse_join_addr(addr_text)?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("не удалось подключиться к {}: {e}", addr))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| format!("ошибка сокета: {e}"))?;
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream
            .read_exact(&mut byte)
            .map_err(|e| format!("нет ответа от хоста: {e}"))?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > 4096 {
            return Err("слишком длинный ответ хоста".to_string());
        }
    }
    let text = String::from_utf8_lossy(&line);
    let msg =
        NetMsg::parse(text.trim()).ok_or_else(|| "хост прислал некорректный ответ".to_string())?;
    let config = match msg {
        NetMsg::Start(config) => config,
        _ => return Err("ожидался START от хоста".to_string()),
    };
    let _ = stream.set_read_timeout(None);
    let conn = NetConn::new(stream).map_err(|e| format!("ошибка сокета: {e}"))?;
    Ok((conn, config))
}

fn coop_host_apply_reveal(game: &mut Game, net: &mut NetState, x: i32, y: i32, by_host: bool) {
    if game.game_over {
        return;
    }
    let had_safe_zone = game.safe_zone.is_some();
    let new_cells = game.reveal_collect(x, y);
    if !had_safe_zone {
        if let Some((sx, sy)) = game.safe_zone {
            net.send(NetMsg::SafeZone { x: sx, y: sy });
        }
    }
    for (cx, cy) in new_cells {
        net.send(NetMsg::Reveal { x: cx, y: cy });
    }
    if game.game_over {
        let (ex, ey) = game.exploded.unwrap_or((x, y));
        net.send(NetMsg::Explode {
            by_host,
            x: ex,
            y: ey,
        });
        net.finished = true;
        game.net_note = Some(if by_host {
            "Ты наступил на мину".to_string()
        } else {
            "Напарник наступил на мину".to_string()
        });
    }
}

fn coop_host_apply_chord(game: &mut Game, net: &mut NetState, x: i32, y: i32, by_host: bool) {
    if game.game_over
        || !game.generated.contains(&(x, y))
        || !game.revealed.contains(&(x, y))
        || game.is_mine(x, y)
    {
        return;
    }
    let new_cells = game.chord_collect(x, y);
    net.send(NetMsg::Chord { x, y });
    for (cx, cy) in new_cells {
        net.send(NetMsg::Reveal { x: cx, y: cy });
    }
    if game.game_over {
        let (ex, ey) = game.exploded.unwrap_or((x, y));
        net.send(NetMsg::Explode {
            by_host,
            x: ex,
            y: ey,
        });
        net.finished = true;
        game.net_note = Some(if by_host {
            "Ты наступил на мину".to_string()
        } else {
            "Напарник наступил на мину".to_string()
        });
    }
}

fn coop_host_flag(game: &mut Game, net: &mut NetState, x: i32, y: i32) {
    if game.game_over || !game.generated.contains(&(x, y)) || game.revealed.contains(&(x, y)) {
        return;
    }
    game.toggle_flag(x, y);
    let flag = game.flagged.contains(&(x, y));
    net.send(NetMsg::SetFlag { x, y, flag });
}

fn duel_after_action(game: &mut Game, net: &mut NetState) {
    if net.finished {
        return;
    }
    if game.game_over {
        if !net.sent_lose {
            net.sent_lose = true;
            let (ex, ey) = game.exploded.unwrap_or((0, 0));
            net.send(NetMsg::DuelLose { x: ex, y: ey });
        }
        net.finished = true;
        game.net_note = Some(format!(
            "Поражение: ты наступил на мину. Время: {:.1}с",
            net.match_started.elapsed().as_secs_f64()
        ));
    } else if game.is_complete() {
        net.send(NetMsg::DuelWin);
        net.finished = true;
        game.game_over = true;
        game.popup_visible = true;
        game.pressed = None;
        game.net_note = Some(format!(
            "Победа! Время: {:.1}с",
            net.match_started.elapsed().as_secs_f64()
        ));
    } else {
        let (opened, total) = game.progress_counts();
        net.send(NetMsg::Progress { opened, total });
    }
}

fn duel_local_reveal(game: &mut Game, net: &mut NetState, x: i32, y: i32) {
    if net.finished || game.game_over {
        return;
    }
    let _ = game.reveal_collect(x, y);
    duel_after_action(game, net);
}

fn duel_local_chord(game: &mut Game, net: &mut NetState, x: i32, y: i32) {
    if net.finished || game.game_over {
        return;
    }
    let _ = game.chord_collect(x, y);
    duel_after_action(game, net);
}

fn network_release_press(
    game: &mut Game,
    net: &mut NetState,
    button: MouseButton,
    cell: Option<(i32, i32)>,
) {
    if let Some((px, py, pb)) = game.pressed {
        if pb == button {
            game.pressed = None;
            if cell == Some((px, py)) {
                match (net.config.mode, net.role) {
                    (NetMode::Coop, Role::Client) => {
                        if !game.game_over {
                            net.send(NetMsg::ReqChord { x: px, y: py });
                        }
                    }
                    (NetMode::Coop, Role::Host) => {
                        coop_host_apply_chord(game, net, px, py, true);
                    }
                    (NetMode::Duel, _) => duel_local_chord(game, net, px, py),
                }
            }
        }
    }
}

fn handle_mouse_network(app: &mut App, me: MouseEvent) {
    let (net_opt, game) = (&mut app.net, &mut app.game);
    let Some(net) = net_opt.as_mut() else {
        return;
    };
    let raw_cell = cell_at(game, me.column, me.row);
    let cell = generated_cell_at(game, me.column, me.row);
    let takes_cursor = matches!(
        me.kind,
        MouseEventKind::Moved | MouseEventKind::Down(_) | MouseEventKind::Drag(_)
    );
    if takes_cursor {
        if let Some(pos) = raw_cell {
            game.hover = Some(pos);
        }
    }

    match me.kind {
        MouseEventKind::ScrollUp => {
            if me.modifiers.contains(KeyModifiers::CONTROL) {
                game.zoom_in();
            } else if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_sub(SCROLL_STEP);
            }
            return;
        }
        MouseEventKind::ScrollDown => {
            if me.modifiers.contains(KeyModifiers::CONTROL) {
                game.zoom_out();
            } else if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_add(SCROLL_STEP);
            }
            return;
        }
        MouseEventKind::ScrollLeft => {
            game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            return;
        }
        MouseEventKind::ScrollRight => {
            game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            return;
        }
        MouseEventKind::Down(MouseButton::Middle) => {
            game.dragging = Some(Drag::new(me.column, me.row));
            game.pressed = None;
            return;
        }
        MouseEventKind::Up(MouseButton::Middle) => {
            game.dragging = None;
            return;
        }
        MouseEventKind::Drag(MouseButton::Middle) => {
            game.apply_drag(me.column, me.row);
            if let Some(pos) = cell_at(game, me.column, me.row) {
                game.hover = Some(pos);
            }
            return;
        }
        _ => {}
    }

    if game.game_over {
        game.pressed = None;
        return;
    }

    match me.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((gx, gy)) = cell {
                game.last_click = Some((gx, gy));
                if game.revealed.contains(&(gx, gy)) {
                    if !game.no_chord && !game.is_mine(gx, gy) && game.count_mines(gx, gy) > 0 {
                        game.pressed = Some((gx, gy, MouseButton::Left));
                    }
                } else {
                    match (net.config.mode, net.role) {
                        (NetMode::Coop, Role::Client) => {
                            net.send(NetMsg::ReqReveal { x: gx, y: gy });
                        }
                        (NetMode::Coop, Role::Host) => {
                            coop_host_apply_reveal(game, net, gx, gy, true);
                        }
                        (NetMode::Duel, _) => duel_local_reveal(game, net, gx, gy),
                    }
                }
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            network_release_press(game, net, MouseButton::Left, cell);
        }
        MouseEventKind::Down(MouseButton::Right) => {
            if let Some((gx, gy)) = cell {
                game.last_click = Some((gx, gy));
                if game.revealed.contains(&(gx, gy)) {
                    if !game.no_chord && !game.is_mine(gx, gy) && game.count_mines(gx, gy) > 0 {
                        game.pressed = Some((gx, gy, MouseButton::Right));
                    }
                } else {
                    match (net.config.mode, net.role) {
                        (NetMode::Coop, Role::Client) => {
                            net.send(NetMsg::ReqSetFlag { x: gx, y: gy });
                        }
                        (NetMode::Coop, Role::Host) => {
                            coop_host_flag(game, net, gx, gy);
                        }
                        (NetMode::Duel, _) => game.toggle_flag(gx, gy),
                    }
                }
            }
        }
        MouseEventKind::Up(MouseButton::Right) => {
            network_release_press(game, net, MouseButton::Right, cell);
        }
        _ => {}
    }
}

fn handle_app_mouse(app: &mut App, me: MouseEvent) {
    if app.screen == Screen::Menu {
        if me.kind == MouseEventKind::Down(MouseButton::Left) {
            for &(rect, row) in &app.menu_hitboxes {
                if me.column >= rect.x
                    && me.column < rect.x.saturating_add(rect.width)
                    && me.row >= rect.y
                    && me.row < rect.y.saturating_add(rect.height)
                {
                    if activate_menu_row(app, row) {
                        app.quit_requested = true;
                    }
                    break;
                }
            }
        }
        return;
    }
    if app.screen != Screen::Playing {
        return;
    }
    if app.net.is_none() {
        handle_mouse(&mut app.game, me);
    } else {
        handle_mouse_network(app, me);
    }
}

fn adjust_menu_setting(app: &mut App, delta: isize) {
    if delta == 0 {
        return;
    }
    let o = &mut app.single_opts;
    match app.menu_sel {
        0 => {
            o.mode = if o.mode == SingleMode::Infinite {
                SingleMode::Finite
            } else {
                SingleMode::Infinite
            };
        }
        1 => {
            o.size_idx =
                (o.size_idx as isize + delta).rem_euclid(SINGLE_SIZES.len() as isize) as usize;
        }
        2 => {
            o.density_idx = (o.density_idx as isize + delta)
                .rem_euclid(SINGLE_DENSITIES.len() as isize) as usize;
        }
        3 => o.no_chord = !o.no_chord,
        4 => o.no_flags = !o.no_flags,
        5 => o.fog = !o.fog,
        6 => {
            o.time_idx =
                (o.time_idx as isize + delta).rem_euclid(SINGLE_TIMES.len() as isize) as usize;
        }
        _ => {}
    }
}

fn activate_menu_row(app: &mut App, row: usize) -> bool {
    app.menu_sel = row;
    match row {
        0..=6 => {
            adjust_menu_setting(app, 1);
            false
        }
        7 => {
            app.start_single();
            false
        }
        8 => {
            app.host_opts = HostOptions::new();
            app.join_error = None;
            app.screen = Screen::HostSetup;
            false
        }
        9 => {
            app.start_join_search();
            false
        }
        10 => true,
        _ => false,
    }
}

fn apply_key_action_network(game: &mut Game, net: &mut NetState, primary: bool) {
    if game.game_over {
        return;
    }
    let Some((x, y)) = game.hover else {
        return;
    };
    if !game.generated.contains(&(x, y)) {
        return;
    }
    game.last_click = Some((x, y));
    if primary {
        if game.revealed.contains(&(x, y)) {
            if !game.no_chord && !game.is_mine(x, y) && game.count_mines(x, y) > 0 {
                match (net.config.mode, net.role) {
                    (NetMode::Coop, Role::Client) => {
                        net.send(NetMsg::ReqChord { x, y });
                    }
                    (NetMode::Coop, Role::Host) => {
                        coop_host_apply_chord(game, net, x, y, true);
                    }
                    (NetMode::Duel, _) => duel_local_chord(game, net, x, y),
                }
            }
        } else {
            match (net.config.mode, net.role) {
                (NetMode::Coop, Role::Client) => {
                    net.send(NetMsg::ReqReveal { x, y });
                }
                (NetMode::Coop, Role::Host) => {
                    coop_host_apply_reveal(game, net, x, y, true);
                }
                (NetMode::Duel, _) => duel_local_reveal(game, net, x, y),
            }
        }
    } else if !game.revealed.contains(&(x, y)) {
        match (net.config.mode, net.role) {
            (NetMode::Coop, Role::Client) => {
                net.send(NetMsg::ReqSetFlag { x, y });
            }
            (NetMode::Coop, Role::Host) => {
                coop_host_flag(game, net, x, y);
            }
            (NetMode::Duel, _) => game.toggle_flag(x, y),
        }
    }
}

fn handle_playing_key(app: &mut App, key: KeyEvent) -> bool {
    if app.net.is_none() {
        let code = normalize_key_code(key.code);
        match code {
            KeyCode::Char('r') => {
                app.game.save_progress();
                app.game = new_single_game(&app.single_opts);
                app.last_timer_tick = 0;
                app.last_timer_redraw = Instant::now();
                return false;
            }
            KeyCode::Char('m') => {
                app.game.save_progress();
                app.leave_to_menu();
                return false;
            }
            _ => {}
        }
        return handle_key(&mut app.game, key);
    }
    let finished = app.net.as_ref().map(|n| n.finished).unwrap_or(false);
    let is_host = app
        .net
        .as_ref()
        .map(|n| n.role == Role::Host)
        .unwrap_or(false);
    let code = normalize_key_code(key.code);
    match code {
        KeyCode::Char('q') => {
            app.close_connection();
            return true;
        }
        KeyCode::Esc => {
            app.leave_to_menu();
            return false;
        }
        KeyCode::Char('m') => {
            app.leave_to_menu();
            return false;
        }
        KeyCode::Char('r') => {
            if finished && is_host {
                app.restart_host_match();
            }
            return false;
        }
        _ => {}
    }
    if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        if let Some(primary) = resolve_action_key(code) {
            if let Some(net) = app.net.as_mut() {
                apply_key_action_network(&mut app.game, net, primary);
            }
            return false;
        }
    }
    let _ = handle_key(&mut app.game, key);
    false
}

fn handle_app_key(app: &mut App, key: KeyEvent) -> bool {
    if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return false;
    }
    let raw_ctrl_c = matches!(key.code, KeyCode::Char('\u{3}'));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL) || raw_ctrl_c;
    if ctrl && normalize_key_code(key.code) == KeyCode::Char('c') {
        app.close_connection();
        return true;
    }

    match app.screen {
        Screen::Menu => {
            let items = 11usize;
            match normalize_key_code(key.code) {
                KeyCode::Esc | KeyCode::Char('q') => true,
                KeyCode::Char('w') | KeyCode::Up => {
                    app.menu_sel = (app.menu_sel + items - 1) % items;
                    false
                }
                KeyCode::Char('s') | KeyCode::Down => {
                    app.menu_sel = (app.menu_sel + 1) % items;
                    false
                }
                KeyCode::Char('a') | KeyCode::Left => {
                    adjust_menu_setting(app, -1);
                    false
                }
                KeyCode::Char('d') | KeyCode::Right => {
                    adjust_menu_setting(app, 1);
                    false
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    let row = app.menu_sel;
                    activate_menu_row(app, row)
                }
                _ => false,
            }
        }
        Screen::HostSetup => match normalize_key_code(key.code) {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.screen = Screen::Menu;
                false
            }
            KeyCode::Char('w') | KeyCode::Up => {
                app.host_opts.focus = (app.host_opts.focus + 5) % 6;
                false
            }
            KeyCode::Char('s') | KeyCode::Down => {
                app.host_opts.focus = (app.host_opts.focus + 1) % 6;
                false
            }
            KeyCode::Char('a') | KeyCode::Left => {
                app.host_opts.adjust(-1);
                false
            }
            KeyCode::Char('d') | KeyCode::Right => {
                app.host_opts.adjust(1);
                false
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if app.host_opts.focus >= 5 {
                    if let Err(err) = app.start_host_lobby() {
                        app.join_error = Some(err);
                    }
                } else {
                    app.host_opts.adjust(1);
                }
                false
            }
            _ => false,
        },
        Screen::JoinInput => match key.code {
            KeyCode::Esc => {
                app.discovery = None;
                app.discovered.clear();
                app.discovered_sel = 0;
                app.screen = Screen::Menu;
                app.join_error = None;
                false
            }
            KeyCode::Enter => {
                app.try_join();
                false
            }
            KeyCode::Up => {
                if !app.discovered.is_empty() {
                    app.discovered_sel =
                        (app.discovered_sel + app.discovered.len() - 1) % app.discovered.len();
                }
                false
            }
            KeyCode::Down => {
                if !app.discovered.is_empty() {
                    app.discovered_sel = (app.discovered_sel + 1) % app.discovered.len();
                }
                false
            }
            KeyCode::Backspace => {
                app.join_input.pop();
                false
            }
            KeyCode::Char(c) if !ctrl && !c.is_control() => {
                if app.join_input.len() < 64 {
                    app.join_input.push(c);
                }
                false
            }
            _ => false,
        },
        Screen::Lobby => match normalize_key_code(key.code) {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.leave_to_menu();
                false
            }
            _ => false,
        },
        Screen::Playing => handle_playing_key(app, key),
    }
}

fn centered_panel(area: Rect, max_w: u16, max_h: u16) -> Rect {
    if area.width == 0 || area.height == 0 {
        return area;
    }
    let w = max_w
        .min(area.width.saturating_sub(2).max(1))
        .min(area.width);
    let h = max_h
        .min(area.height.saturating_sub(2).max(1))
        .min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn render_panel(f: &mut Frame, area: Rect, title: &str, lines: Vec<Line<'static>>) {
    f.render_widget(Clear, area);
    let bg_style = Style::default().bg(POPUP_BG);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title.to_string())
        .title_alignment(Alignment::Center)
        .border_style(Style::default().fg(Color::Cyan))
        .style(bg_style);
    let para = Paragraph::new(Text::from(lines))
        .style(bg_style)
        .wrap(Wrap { trim: false })
        .block(block);
    f.render_widget(para, area);
}

fn draw_menu(f: &mut Frame, app: &mut App) {
    app.menu_hitboxes.clear();
    let area = centered_panel(f.area(), 78, 22);
    if area.width == 0 || area.height == 0 {
        return;
    }
    f.render_widget(Clear, area);
    let bg_style = Style::default().bg(POPUP_BG);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" INFINITE MINESWEEPER ")
        .title_alignment(Alignment::Center)
        .border_style(Style::default().fg(Color::Cyan))
        .style(bg_style);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let fill: Vec<Line> = (0..inner.height)
        .map(|_| Line::from(Span::styled(" ".repeat(inner.width as usize), bg_style)))
        .collect();
    f.render_widget(Paragraph::new(Text::from(fill)), inner);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let o = app.single_opts;
    let mode_label = if o.mode == SingleMode::Infinite {
        "Бесконечный"
    } else {
        "Конечный"
    };
    let (w, h) = o.size();
    let (density, density_name) = SINGLE_DENSITIES[o.density_idx.min(SINGLE_DENSITIES.len() - 1)];
    let time_label = match o.time_idx {
        0 => "Выкл",
        1 => "3 мин",
        _ => "5 мин",
    };
    let check = |on: bool| if on { "[x]" } else { "[ ]" };
    let items = vec![
        format!("Режим: {}", mode_label),
        format!("Размер конечного поля: {}×{}", w, h),
        format!("Плотность мин: {}% ({})", density, density_name),
        format!("Без аккордов {}", check(o.no_chord)),
        format!("Без флагов {}", check(o.no_flags)),
        format!("Мягкий туман (R=7) {}", check(o.fog)),
        format!("Ограничение времени на раунд: {}", time_label),
        "[ Начать игру ]".to_string(),
        "[ Создать комнату (LAN Host) ]".to_string(),
        "[ Подключиться (LAN Join) ]".to_string(),
        "[ Выход ]".to_string(),
    ];

    let bottom = inner.y.saturating_add(inner.height);
    let header_style = Style::default()
        .fg(Color::Cyan)
        .bg(POPUP_BG)
        .add_modifier(Modifier::BOLD);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "  Настройки одиночной игры и LAN",
            header_style,
        )))
        .style(bg_style),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let start_y = inner.y.saturating_add(2);
    let items_limit = bottom.saturating_sub(2);
    for (row, text) in items.iter().enumerate() {
        let y = start_y.saturating_add(row as u16);
        if y >= items_limit {
            break;
        }
        let rect = Rect::new(inner.x, y, inner.width, 1);
        app.menu_hitboxes.push((rect, row));
        let selected = app.menu_sel == row;
        let style = if selected {
            Style::default()
                .fg(Color::Yellow)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(POPUP_BG)
        };
        let prefix = if selected { "  > " } else { "    " };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(format!("{prefix}{text}"), style)))
                .style(bg_style),
            rect,
        );
    }
    if inner.height >= 2 {
        let hint_style = Style::default().fg(Color::DarkGray).bg(POPUP_BG);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  ↑/↓ или W/S: пункт | ←/→, A/D, Enter/Space: изменить/старт | мышь: клик",
                hint_style,
            )))
            .style(bg_style),
            Rect::new(inner.x, bottom - 2, inner.width, 1),
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  m во время игры: выход в меню | q: выход",
                hint_style,
            )))
            .style(bg_style),
            Rect::new(inner.x, bottom - 1, inner.width, 1),
        );
    }
}

fn draw_host_setup(f: &mut Frame, app: &App) {
    let area = centered_panel(f.area(), 74, 17);
    let o = &app.host_opts;
    let labels = [
        format!("Режим: {}", o.mode_label()),
        format!("Поле: {}", o.field_label()),
        format!("Плотность мин: {}", o.density_label()),
        format!("Усложнение: {}", o.hard_label()),
        format!("Таймер: {}", o.time_label()),
        "Создать комнату".to_string(),
    ];
    let mut lines = vec![Line::from("")];
    for (i, label) in labels.iter().enumerate() {
        let selected = i == o.focus;
        let style = if selected {
            Style::default()
                .fg(Color::Yellow)
                .bg(POPUP_BG)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(POPUP_BG)
        };
        let prefix = if selected { "  > " } else { "    " };
        lines.push(Line::from(Span::styled(format!("{prefix}{label}"), style)));
    }
    lines.push(Line::from(""));
    if let Some(err) = &app.join_error {
        lines.push(Line::from(Span::styled(
            format!("  Ошибка: {}", err),
            Style::default().fg(Color::Red),
        )));
    }
    lines.push(Line::from(Span::styled(
        "  ←/→ или A/D: изменить | ↑/↓: пункт | Enter: создать | Esc: назад",
        Style::default().fg(Color::DarkGray),
    )));
    render_panel(f, area, " СОЗДАТЬ КОМНАТУ (HOST) ", lines);
}

fn join_target(input: &str, discovered: &[DiscoveredHost], selected: usize) -> String {
    if input.trim().is_empty() {
        discovered
            .get(selected)
            .map(|host| host.addr.to_string())
            .unwrap_or_default()
    } else {
        input.to_string()
    }
}

fn draw_join_input(f: &mut Frame, app: &App) {
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Поиск хостов в локальной сети...",
            Style::default().fg(Color::Cyan),
        )),
    ];
    if app.discovered.is_empty() {
        lines.push(Line::from(Span::styled(
            "  Пока никого не найдено — хост должен быть в лобби",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        const MAX_VISIBLE: usize = 5;
        let len = app.discovered.len();
        let sel = app.discovered_sel.min(len - 1);
        let start = if len <= MAX_VISIBLE {
            0
        } else {
            let half = MAX_VISIBLE / 2;
            sel.saturating_sub(half).min(len - MAX_VISIBLE)
        };
        for (idx, host) in app
            .discovered
            .iter()
            .enumerate()
            .skip(start)
            .take(MAX_VISIBLE)
        {
            let selected = idx == sel;
            let style = if selected {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            let prefix = if selected { "  > " } else { "    " };
            let suffix = if host.addr.ip().is_loopback() {
                " (этот ПК)"
            } else {
                ""
            };
            lines.push(Line::from(Span::styled(
                format!("{prefix}{}  {}{suffix}", host.addr, host.name),
                style,
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Вручную (IP[:порт]):",
        Style::default().fg(Color::Gray),
    )));
    lines.push(Line::from(Span::styled(
        format!("  > {}_", app.join_input),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    if let Some(err) = &app.join_error {
        lines.push(Line::from(Span::styled(
            format!("  {}", err),
            Style::default().fg(Color::Red),
        )));
        lines.push(Line::from(Span::styled(
            "  На хосте должен быть открыт TCP 7777 (и UDP 7778 для поиска)",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "  Пустой Enter: выбранный хост (или 127.0.0.1:7777)",
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines.push(Line::from(Span::styled(
        "  ↑/↓: выбор хоста | Enter: подключиться | Backspace: стереть | Esc: назад",
        Style::default().fg(Color::DarkGray),
    )));
    let height = (lines.len() as u16 + 2).clamp(10, 24);
    let area = centered_panel(f.area(), 78, height);
    render_panel(f, area, " ПОДКЛЮЧИТЬСЯ (JOIN) ", lines);
}

fn draw_lobby(f: &mut Frame, app: &App) {
    let area = centered_panel(f.area(), 78, 15);
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Ожидание подключения игрока...",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!(
                "  Для друга в сети (LAN): {}:{}",
                app.lan_ip, app.listen_port
            ),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!("  Для 2-го окна на этом ПК: 127.0.0.1:{}", app.listen_port),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    if app.host_discovery.is_some() {
        lines.push(Line::from(Span::styled(
            "  Комната находится автоматически в меню «Подключиться (LAN Join)»",
            Style::default().fg(Color::Gray),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "  Авто-поиск недоступен (UDP 7778 занят) — используйте адрес выше",
            Style::default().fg(Color::DarkGray),
        )));
    }
    lines.push(Line::from(""));
    if let Some(cfg) = &app.host_config {
        lines.push(Line::from(Span::styled(
            format!(
                "  Режим: {} | Поле: {} | Мины: {}% | Таймер: {}",
                cfg.mode.title(),
                if cfg.infinite {
                    "бесконечное".to_string()
                } else {
                    format!("{}×{}", cfg.width, cfg.height)
                },
                cfg.density,
                if cfg.time_limit == 0 {
                    "без".to_string()
                } else {
                    format!("{}с", cfg.time_limit)
                }
            ),
            Style::default().fg(Color::Gray),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Firewall хоста: TCP 7777 и UDP 7778 | Esc / q — отменить ожидание",
        Style::default().fg(Color::DarkGray),
    )));
    render_panel(f, area, " ЛОББИ ", lines);
}

fn draw_app(f: &mut Frame, app: &mut App) {
    match app.screen {
        Screen::Menu => draw_menu(f, app),
        Screen::HostSetup => draw_host_setup(f, app),
        Screen::JoinInput => draw_join_input(f, app),
        Screen::Lobby => draw_lobby(f, app),
        Screen::Playing => draw_ui(f, &mut app.game),
    }
}

fn run_app(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> io::Result<()> {
    let mut dirty = true;
    loop {
        if app.pump_network() {
            dirty = true;
        }
        if dirty {
            terminal.draw(|f| draw_app(f, app))?;
            dirty = false;
        }
        let timeout = if app.network_active() {
            Duration::from_millis(25)
        } else {
            Duration::from_millis(100)
        };
        if event::poll(timeout)? {
            dirty = true;
            loop {
                match event::read()? {
                    Event::Key(key) => {
                        if handle_app_key(app, key) {
                            return Ok(());
                        }
                    }
                    Event::Mouse(me) => handle_app_mouse(app, me),
                    Event::Resize(_, _) => {}
                    _ => {}
                }
                if app.quit_requested {
                    return Ok(());
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(e) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture) {
            let _ = disable_raw_mode();
            return Err(e);
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen, DisableMouseCapture, Show);
    }
}

fn main() -> io::Result<()> {
    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    let mut app = App::new();
    let result = run_app(&mut terminal, &mut app);
    app.game.save_progress();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arts::Unlock;

    fn temp_save_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "infinite-minesweeper-test-{}-{}-{}.dat",
            std::process::id(),
            tag,
            nanos
        ))
    }

    fn temp_dir_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "infinite-minesweeper-test-dir-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ))
    }

    fn test_game(seed: u64, best: usize) -> Game {
        Game::with_progress_at(
            seed,
            Progress {
                best,
                total_opened: 0,
                selected_idx: 0,
            },
            temp_save_path("game"),
        )
    }

    fn finite_test_game(seed: u64, width: u16, height: u16, density: u8) -> Game {
        let mut g = Game::with_progress_at(seed, Progress::default(), temp_save_path("finite"));
        g.finite = Some((width, height));
        g.generated = initial_generated(Some((width, height)));
        g.density = density;
        g.track_progress = true;
        g
    }

    #[test]
    fn character_list_is_valid() {
        assert_eq!(CHARACTERS[0].name, "Лис");
        assert_eq!(CHARACTERS[0].unlock, Unlock::Best(0));
        assert_eq!(CHARACTERS[0].art, arts::FOX);
        assert!(CHARACTERS.len() >= 6);
        for ch in CHARACTERS {
            assert!(!ch.name.trim().is_empty());
            assert!(!ch.quote.trim().is_empty());
            assert!(!ch.art.trim().is_empty(), "{} art is empty", ch.name);
            let lines: Vec<&str> = ch.art.lines().collect();
            assert!(lines.len() <= 28, "{} art is too tall", ch.name);
            for line in lines {
                assert!(line.width() <= 55, "{} art line is too wide", ch.name);
            }
        }
    }

    #[test]
    fn safe_zone_protects_first_click_area() {
        let mut g = test_game(0x1234_5678, 0);
        assert_eq!(g.safe_zone, None);
        g.reveal(0, 0);
        assert_eq!(g.safe_zone, Some((0, 0)));
        for dy in -1..=1 {
            for dx in -1..=1 {
                assert!(
                    !g.is_mine(dx, dy),
                    "safe cell ({}, {}) must not be a mine",
                    dx,
                    dy
                );
            }
        }
        assert!(g.revealed.contains(&(0, 0)));
    }

    #[test]
    fn starting_island_and_void_interactions() {
        let mut g = test_game(1, 0);
        assert_eq!(g.generated.len(), 9);
        for y in -1..=1 {
            for x in -1..=1 {
                assert!(g.generated.contains(&(x, y)));
            }
        }
        assert!(!g.generated.contains(&(2, 0)));
        assert!(!g.generated.contains(&(0, 2)));
        assert!(!g.generated.contains(&(-2, 0)));
        assert!(!g.generated.contains(&(4, 0)));

        // Clicking/flagging void cells is ignored.
        g.reveal(4, 0);
        assert!(g.safe_zone.is_none());
        assert!(g.revealed.is_empty());
        assert!(!g.game_over);
        g.toggle_flag(4, 0);
        assert!(g.flagged.is_empty());

        // Mouse mapping ignores void cells but still maps generated ones.
        g.scale = 2; // 2x1 cells
        g.camera = (0, 0);
        g.board_inner = Rect::new(0, 0, 100, 100);
        assert_eq!(generated_cell_at(&g, 0, 0), Some((0, 0)));
        assert_eq!(generated_cell_at(&g, 4 * 2, 0), None);

        // Clicking a starting island cell starts the game and expands the field.
        g.reveal(0, 0);
        assert_eq!(g.safe_zone, Some((0, 0)));
        assert!(g.revealed.contains(&(0, 0)));
        assert!(g.generated.len() > 9);
        assert!(g.generated.contains(&(2, 2)));
    }

    #[test]
    fn start_centers_camera_once() {
        let mut g = test_game(1, 0);
        assert!(g.needs_center);
        g.scale = 2; // 2x1 cells
        g.board_inner = Rect::new(0, 0, 80, 30);
        g.center_start_if_needed();
        assert!(!g.needs_center);
        assert_eq!(g.camera, (-20, -15));

        g.camera = (1, 2);
        g.center_start_if_needed();
        assert_eq!(g.camera, (1, 2));
    }

    #[test]
    fn is_mine_is_deterministic_for_same_seed() {
        let a = test_game(42, 0);
        let b = test_game(42, 0);
        for y in -20..20 {
            for x in -20..20 {
                assert_eq!(a.is_mine(x, y), b.is_mine(x, y));
            }
        }
        let c = test_game(43, 0);
        let mut diff = 0;
        for y in -20..20 {
            for x in -20..20 {
                if a.is_mine(x, y) != c.is_mine(x, y) {
                    diff += 1;
                }
            }
        }
        assert!(diff > 0, "different seeds must produce different boards");
    }

    #[test]
    fn reveal_flood_fill_expands_zero_region() {
        let mut g = test_game(7, 0);
        // First click at (0,0) is always safe and has zero adjacent mines.
        g.reveal(0, 0);
        let (x, y) = (0, 0);
        assert!(g.revealed.contains(&(x, y)));
        assert!(g.revealed.len() > 1);
        assert!(!g.is_mine(x, y));

        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let (nx, ny) = (x + dx, y + dy);
                assert!(g.revealed.contains(&(nx, ny)));
                assert!(!g.is_mine(nx, ny));
            }
        }

        for &(rx, ry) in &g.revealed {
            assert!(!g.is_mine(rx, ry), "flood fill must never reveal a mine");

            // Radius-2 generated border around every revealed cell.
            for dy in -2..=2 {
                for dx in -2..=2 {
                    assert!(
                        g.generated.contains(&(rx + dx, ry + dy)),
                        "generated must include radius 2 around ({}, {})",
                        rx,
                        ry
                    );
                }
            }

            // All 8 neighbors are generated and count_mines matches them exactly.
            let mut manual = 0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let n = (rx + dx, ry + dy);
                    assert!(g.generated.contains(&n));
                    if g.is_mine(n.0, n.1) {
                        manual += 1;
                    }
                }
            }
            assert_eq!(g.count_mines(rx, ry), manual);

            if g.count_mines(rx, ry) == 0 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        assert!(
                            g.revealed.contains(&(rx + dx, ry + dy)),
                            "all neighbors of a zero cell must be revealed"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn reveal_at_starting_island_edge_expands_outward() {
        let mut g = test_game(11, 0);
        g.reveal(1, 1);
        assert_eq!(g.safe_zone, Some((1, 1)));
        assert!(g.revealed.contains(&(1, 1)));
        assert!(g.generated.contains(&(3, 3)));
        assert!(g.generated.contains(&(-1, -1)));
        assert!(g.generated.len() > 9);
    }

    #[test]
    fn chord_requires_exact_flag_count_and_reveals_safe_neighbors() {
        let mut g = test_game(99, 0);
        g.safe_zone = Some((1000, 1000));

        let mut found = None;
        'outer: for y in -100..100 {
            for x in -100..100 {
                if !g.is_mine(x, y) && g.count_mines(x, y) > 0 {
                    let mut has_mine = false;
                    let mut has_safe = false;
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            if g.is_mine(x + dx, y + dy) {
                                has_mine = true;
                            } else {
                                has_safe = true;
                            }
                        }
                    }
                    if has_mine && has_safe {
                        found = Some((x, y));
                        break 'outer;
                    }
                }
            }
        }
        let (x, y) = found.expect("no suitable chord cell");
        for dy in -2..=2 {
            for dx in -2..=2 {
                g.generated.insert((x + dx, y + dy));
            }
        }

        let neighbors: Vec<(i32, i32)> = (-1..=1)
            .flat_map(|dy| (-1..=1).map(move |dx| (x + dx, y + dy)))
            .filter(|&(nx, ny)| (nx, ny) != (x, y))
            .collect();
        let mine_neighbors: Vec<(i32, i32)> = neighbors
            .iter()
            .copied()
            .filter(|&(nx, ny)| g.is_mine(nx, ny))
            .collect();
        let safe_neighbors: Vec<(i32, i32)> = neighbors
            .iter()
            .copied()
            .filter(|&(nx, ny)| !g.is_mine(nx, ny))
            .collect();

        g.revealed.clear();
        g.revealed.insert((x, y));
        g.flagged.clear();
        for &m in mine_neighbors.iter().skip(1) {
            g.flagged.insert(m);
        }
        g.chord(x, y);
        for &s in &safe_neighbors {
            assert!(!g.revealed.contains(&s));
        }

        g.flagged.clear();
        for &m in &mine_neighbors {
            g.flagged.insert(m);
        }
        if let Some(&extra) = safe_neighbors.first() {
            g.flagged.insert(extra);
        }
        g.chord(x, y);
        for &s in &safe_neighbors {
            if !g.flagged.contains(&s) {
                assert!(!g.revealed.contains(&s));
            }
        }

        g.revealed.clear();
        g.revealed.insert((x, y));
        g.flagged.clear();
        for &m in &mine_neighbors {
            g.flagged.insert(m);
        }
        g.chord(x, y);
        for &s in &safe_neighbors {
            assert!(g.revealed.contains(&s), "safe neighbor {:?} must open", s);
        }
        for &m in &mine_neighbors {
            assert!(!g.revealed.contains(&m));
        }
    }

    #[test]
    fn progress_file_roundtrip_and_legacy_format() {
        let path = temp_save_path("progress");

        let progress = Progress {
            best: 12,
            total_opened: 345,
            selected_idx: 3,
        };
        save_to(&path, &progress);
        assert_eq!(load_save_from(&path), progress);

        // Old one-number format: best = n, total_opened = n, selected_idx = 0.
        fs::write(&path, "42\n").unwrap();
        let legacy = load_save_from(&path);
        assert_eq!(
            legacy,
            Progress {
                best: 42,
                total_opened: 42,
                selected_idx: 0
            }
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_migration_from_legacy_file() {
        let root = temp_dir_path("migrate");
        fs::create_dir_all(&root).unwrap();
        let new_path = root.join("infinite-minesweeper").join("save.dat");
        let legacy = root.join(LEGACY_FILE);
        fs::write(&legacy, "123\n").unwrap();

        let progress = load_with_migration(&new_path, std::slice::from_ref(&legacy));
        assert_eq!(
            progress,
            Progress {
                best: 123,
                total_opened: 123,
                selected_idx: 0,
            }
        );
        assert!(new_path.exists());
        assert_eq!(load_save_from(&new_path), progress);

        // Existing new save wins; legacy file is never applied again.
        fs::write(&legacy, "999\n").unwrap();
        let again = load_with_migration(&new_path, std::slice::from_ref(&legacy));
        assert_eq!(again, progress);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn best_ignores_exploded_mine() {
        let path = temp_save_path("best");
        let mut g = Game::with_progress_at(
            2024,
            Progress {
                best: 0,
                total_opened: 0,
                selected_idx: 0,
            },
            path.clone(),
        );
        g.reveal(0, 0);
        let opened = g.revealed.len();
        assert!(opened >= 1);
        assert_eq!(g.best, opened);
        assert_eq!(g.total_opened, opened);

        let mut cells: Vec<(i32, i32)> = g.generated.iter().copied().collect();
        cells.sort_unstable();
        let (mx, my) = cells
            .iter()
            .copied()
            .find(|&(x, y)| {
                g.is_mine(x, y) && !g.flagged.contains(&(x, y)) && !g.revealed.contains(&(x, y))
            })
            .expect("no mine in generated area");
        g.reveal(mx, my);

        assert!(g.game_over);
        assert_eq!(g.exploded, Some((mx, my)));
        assert!(!g.revealed.contains(&(mx, my)));
        assert_eq!(g.revealed.len(), opened);
        assert_eq!(g.best, opened);
        assert_eq!(g.total_opened, opened);
        assert_eq!(g.best, g.revealed.len());
        let saved = load_save_from(&path);
        assert_eq!(saved.best, opened);
        assert_eq!(saved.total_opened, opened);
        assert_eq!(saved.selected_idx, g.selected_idx);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn unlocks_by_best_and_total_thresholds() {
        assert_eq!(CHARACTERS[0].unlock, Unlock::Best(0));
        assert!(arts::is_unlocked(0, 0, 0));

        assert!(!arts::is_unlocked(1, 249, 1_000_000));
        assert!(arts::is_unlocked(1, 250, 0));
        assert!(!arts::is_unlocked(2, 1_000_000, 2_499));
        assert!(arts::is_unlocked(2, 0, 2_500));
        assert!(!arts::is_unlocked(3, 749, 1_000_000));
        assert!(arts::is_unlocked(3, 750, 0));
        assert!(!arts::is_unlocked(4, 1_000_000, 9_999));
        assert!(arts::is_unlocked(4, 0, 10_000));
        assert!(!arts::is_unlocked(5, 1_499, 1_000_000));
        assert!(arts::is_unlocked(5, 1_500, 0));
        assert!(!arts::is_unlocked(6, 1_000_000, 29_999));
        assert!(arts::is_unlocked(6, 0, 30_000));
        assert!(!arts::is_unlocked(7, 2_999, 1_000_000));
        assert!(arts::is_unlocked(7, 3_000, 0));

        assert_eq!(arts::unlocked_count(3_000, 30_000), 8);
        assert_eq!(arts::unlocked_count(250, 2_500), 3);
        assert_eq!(
            arts::next_locked(0, 0).map(|(_, u, _)| u),
            Some(Unlock::Best(250))
        );
        assert_eq!(
            arts::unlock_label(Unlock::Total(10_000)),
            "всего открыто 10 000"
        );
        assert_eq!(arts::unlock_label(Unlock::Best(3_000)), "рекорд 3 000");

        let mut by_best = test_game(1, 0);
        by_best.best = 750;
        by_best.total_opened = 0;
        by_best.check_unlocks();
        assert_eq!(by_best.new_unlock, Some(3));
        assert_eq!(by_best.selected_idx, 0);

        let mut by_total = test_game(2, 0);
        by_total.best = 0;
        by_total.total_opened = 2_500;
        by_total.check_unlocks();
        assert_eq!(by_total.new_unlock, Some(2));
        assert_eq!(by_total.selected_idx, 0);
    }

    #[test]
    fn selected_character_is_fixed_and_locked_view_does_not_overwrite() {
        let path = temp_save_path("selected");
        let mut g = Game::with_progress_at(
            1,
            Progress {
                best: 750,
                total_opened: 0,
                selected_idx: 0,
            },
            path.clone(),
        );

        // Scroll from Fox (0) to Kot (1), which is unlocked at best >= 250.
        g.view_character(1);
        assert_eq!(g.viewed_idx, 1);
        assert_eq!(g.selected_idx, 1);
        assert_eq!(load_save_from(&path).selected_idx, 1);

        // Hvevo (2) requires total_opened >= 2500 and is still locked.
        g.view_character(1);
        assert_eq!(g.viewed_idx, 2);
        assert!(!arts::is_unlocked(2, g.best, g.total_opened));
        assert_eq!(g.selected_idx, 1);
        assert_eq!(load_save_from(&path).selected_idx, 1);

        // Restart restores the saved choice and starts viewing it.
        let reloaded = Game::with_progress_at(2, load_save_from(&path), path.clone());
        assert_eq!(reloaded.selected_idx, 1);
        assert_eq!(reloaded.viewed_idx, 1);

        // Next game over keeps the chosen character, not the locked slot.
        g.finish_game_over();
        assert_eq!(g.selected_idx, 1);
        assert_eq!(g.viewed_idx, 1);
        assert_eq!(load_save_from(&path).selected_idx, 1);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn new_unlock_notifies_without_overwriting_selected_character() {
        let path = temp_save_path("new-unlock");
        let mut g = Game::with_progress_at(
            3,
            Progress {
                best: 249,
                total_opened: 0,
                selected_idx: 0,
            },
            path.clone(),
        );

        g.best = 250;
        g.check_unlocks();
        assert_eq!(g.new_unlock, Some(1));
        assert_eq!(g.selected_idx, 0);

        g.finish_game_over();
        assert_eq!(g.selected_idx, 0);
        assert_eq!(g.viewed_idx, 0);
        assert_eq!(load_save_from(&path).selected_idx, 0);

        // Player may choose the newly unlocked character manually.
        g.view_character(1);
        assert_eq!(g.viewed_idx, 1);
        assert_eq!(g.selected_idx, 1);
        assert_eq!(load_save_from(&path).selected_idx, 1);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn cell_at_maps_coordinates_for_all_scales() {
        for scale in MIN_SCALE..=MAX_SCALE {
            let (cell_w, cell_h) = cell_size(scale);
            let mut g = test_game(1, 0);
            g.scale = scale;
            g.camera = (3, -2);
            let inner = Rect::new(10, 5, cell_w * 3, cell_h * 2);
            g.board_inner = inner;

            assert_eq!(cell_at(&g, inner.x, inner.y), Some((3, -2)));
            let col2_x = inner.x + cell_w * 2 + (cell_w - 1);
            let row1_y = inner.y + cell_h + (cell_h - 1);
            assert_eq!(cell_at(&g, col2_x, row1_y), Some((5, -1)));

            // Partial trailing cells are still part of the last cell.
            let partial = Rect::new(10, 5, cell_w * 3 + 1, cell_h * 2);
            g.board_inner = partial;
            assert_eq!(
                cell_at(&g, partial.x + partial.width - 1, partial.y),
                Some((3 + 3, -2))
            );

            // Outside the board inner area is rejected.
            assert_eq!(cell_at(&g, partial.x - 1, partial.y), None);
            assert_eq!(cell_at(&g, partial.x, partial.y - 1), None);
            assert_eq!(cell_at(&g, partial.x + partial.width, partial.y), None);
            assert_eq!(cell_at(&g, partial.x, partial.y + partial.height), None);
        }
    }

    #[test]
    fn zoom_keeps_visible_center_and_clamps() {
        let mut g = test_game(5, 0);
        g.board_inner = Rect::new(0, 0, 90, 30);
        g.scale = 2;
        g.camera = (10, -4);
        let center = g.visible_center();

        g.zoom_in();
        assert_eq!(g.scale, 3);
        assert_eq!(g.visible_center(), center);
        g.zoom_in();
        assert_eq!(g.scale, 4);
        assert_eq!(g.visible_center(), center);
        let cam_at_max = g.camera;
        g.zoom_in();
        assert_eq!(g.scale, 4);
        assert_eq!(g.camera, cam_at_max);

        g.zoom_out();
        assert_eq!(g.scale, 3);
        assert_eq!(g.visible_center(), center);
        g.zoom_out();
        assert_eq!(g.scale, 2);
        assert_eq!(g.visible_center(), center);
        g.zoom_out();
        assert_eq!(g.scale, 1);
        assert_eq!(g.visible_center(), center);
        let cam_at_min = g.camera;
        g.zoom_out();
        assert_eq!(g.scale, 1);
        assert_eq!(g.camera, cam_at_min);
    }

    #[test]
    fn coop_sync_safe_zone_and_set_flag_over_localhost() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client_stream = TcpStream::connect(addr).unwrap();
        let (host_stream, _) = listener.accept().unwrap();
        let mut host_conn = NetConn::new(host_stream).unwrap();
        let mut client_conn = NetConn::new(client_stream).unwrap();

        let config = MatchConfig {
            seed: 77,
            mode: NetMode::Coop,
            infinite: false,
            width: 16,
            height: 12,
            density: 15,
            hard_mode: false,
            time_limit: 0,
        };
        let host_path = temp_save_path("coop-host");
        let client_path = temp_save_path("coop-client");
        let mut host_game =
            Game::with_match_config(config.seed, Progress::default(), host_path.clone(), &config);
        let mut client_game = Game::with_match_config(
            config.seed,
            Progress::default(),
            client_path.clone(),
            &config,
        );

        // Host performs the first reveal and broadcasts SAFE_ZONE, then every REVEAL.
        let new_cells = host_game.reveal_collect(0, 0);
        assert!(!new_cells.is_empty());
        let (sx, sy) = host_game.safe_zone.unwrap();
        host_conn.send(&NetMsg::SafeZone { x: sx, y: sy });
        for &(cx, cy) in &new_cells {
            host_conn.send(&NetMsg::Reveal { x: cx, y: cy });
        }

        // Host fixes a closed cell flag and sends explicit SET_FLAG state.
        let mut closed: Vec<(i32, i32)> = host_game
            .generated
            .iter()
            .copied()
            .filter(|&(x, y)| !host_game.revealed.contains(&(x, y)))
            .collect();
        closed.sort_unstable();
        let (fx, fy) = closed[0];
        host_game.toggle_flag(fx, fy);
        let expected_flag = host_game.flagged.contains(&(fx, fy));
        assert!(expected_flag);
        host_conn.send(&NetMsg::SetFlag {
            x: fx,
            y: fy,
            flag: expected_flag,
        });
        host_conn.flush();

        let expected_msgs = 1 + new_cells.len() + 1;
        let mut received = Vec::new();
        let started = Instant::now();
        while received.len() < expected_msgs && started.elapsed() < Duration::from_secs(2) {
            received.extend(client_conn.poll());
            if received.len() < expected_msgs {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(received.len(), expected_msgs);
        for msg in received {
            match msg {
                NetMsg::SafeZone { x, y } => client_game.apply_remote_safe_zone(x, y),
                NetMsg::Reveal { x, y } => client_game.apply_remote_reveal(x, y),
                NetMsg::SetFlag { x, y, flag } => client_game.apply_remote_set_flag(x, y, flag),
                other => panic!("unexpected message: {:?}", other),
            }
        }
        assert_eq!(client_game.safe_zone, host_game.safe_zone);
        assert_eq!(client_game.revealed, host_game.revealed);
        assert_eq!(client_game.flagged, host_game.flagged);

        // Client request -> host applies and replies with authoritative state.
        client_conn.send(&NetMsg::ReqSetFlag { x: fx, y: fy });
        client_conn.flush();
        let mut reqs = Vec::new();
        let started = Instant::now();
        while reqs.is_empty() && started.elapsed() < Duration::from_secs(2) {
            reqs.extend(host_conn.poll());
            if reqs.is_empty() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(reqs, vec![NetMsg::ReqSetFlag { x: fx, y: fy }]);

        host_game.toggle_flag(fx, fy);
        let flag_now = host_game.flagged.contains(&(fx, fy));
        assert!(!flag_now);
        host_conn.send(&NetMsg::SetFlag {
            x: fx,
            y: fy,
            flag: flag_now,
        });
        host_conn.flush();
        let mut replies = Vec::new();
        let started = Instant::now();
        while replies.is_empty() && started.elapsed() < Duration::from_secs(2) {
            replies.extend(client_conn.poll());
            if replies.is_empty() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(
            replies,
            vec![NetMsg::SetFlag {
                x: fx,
                y: fy,
                flag: flag_now,
            }]
        );
        client_game.apply_remote_set_flag(fx, fy, flag_now);
        assert_eq!(client_game.flagged, host_game.flagged);

        let _ = fs::remove_file(host_path);
        let _ = fs::remove_file(client_path);
    }

    #[test]
    fn modifiers_disable_chord_and_flags() {
        let mut g = test_game(99, 0);
        g.no_flags = true;
        g.toggle_flag(0, 0);
        assert!(g.flagged.is_empty());
        g.no_flags = false;
        g.toggle_flag(0, 0);
        assert!(g.flagged.contains(&(0, 0)));
        g.toggle_flag(0, 0);
        assert!(g.flagged.is_empty());

        let mut g = test_game(99, 0);
        g.safe_zone = Some((1000, 1000));
        let mut found = None;
        'outer: for y in -100..100 {
            for x in -100..100 {
                if !g.is_mine(x, y) && g.count_mines(x, y) > 0 {
                    let mut has_mine = false;
                    let mut has_safe = false;
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            if g.is_mine(x + dx, y + dy) {
                                has_mine = true;
                            } else {
                                has_safe = true;
                            }
                        }
                    }
                    if has_mine && has_safe {
                        found = Some((x, y));
                        break 'outer;
                    }
                }
            }
        }
        let (x, y) = found.expect("no chord cell");
        for dy in -2..=2 {
            for dx in -2..=2 {
                g.generated.insert((x + dx, y + dy));
            }
        }
        let neighbors: Vec<(i32, i32)> = (-1..=1)
            .flat_map(|dy| (-1..=1).map(move |dx| (x + dx, y + dy)))
            .filter(|&(nx, ny)| (nx, ny) != (x, y))
            .collect();
        let mine_neighbors: Vec<(i32, i32)> = neighbors
            .iter()
            .copied()
            .filter(|&(nx, ny)| g.is_mine(nx, ny))
            .collect();
        let safe_neighbors: Vec<(i32, i32)> = neighbors
            .iter()
            .copied()
            .filter(|&(nx, ny)| !g.is_mine(nx, ny))
            .collect();
        g.revealed.insert((x, y));
        for &m in &mine_neighbors {
            g.flagged.insert(m);
        }
        g.no_chord = true;
        g.chord(x, y);
        for &s in &safe_neighbors {
            assert!(!g.revealed.contains(&s));
        }
        g.no_chord = false;
        g.chord(x, y);
        for &s in &safe_neighbors {
            assert!(g.revealed.contains(&s));
        }
    }

    #[test]
    fn finite_win_requires_all_safe_cells_open() {
        let mut g = finite_test_game(5, 9, 9, 15);
        g.safe_zone = Some((0, 0));
        let (x0, y0, x1, y1) = finite_bounds(g.finite).unwrap();
        let safe_cells: Vec<(i32, i32)> = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| !g.is_mine(x, y))
            .collect();
        assert!(safe_cells.len() > 1);
        let last = *safe_cells.last().unwrap();
        for &(x, y) in &safe_cells[..safe_cells.len() - 1] {
            g.revealed.insert((x, y));
        }
        assert!(!g.is_complete());
        assert!(!g.game_over);

        let newly = g.reveal_collect(last.0, last.1);
        assert!(newly.contains(&last));
        assert!(g.is_complete());
        assert!(g.game_over);
        assert!(g.won);
        assert!(g.result_note.as_deref().unwrap_or("").contains("Победа"));
        let _ = fs::remove_file(&g.save_path);
    }

    #[test]
    fn round_timer_starts_on_first_click_and_expires() {
        let mut g = finite_test_game(1, 9, 9, 15);
        g.time_limit = 180;
        g.started_at = None;
        assert!(!g.time_expired());
        assert_eq!(g.remaining_secs(), Some(180));
        assert_eq!(g.elapsed_secs(), 0.0);

        g.reveal(0, 0);
        assert!(g.started_at.is_some());
        assert!(!g.time_expired());
        g.started_at = Some(Instant::now() - Duration::from_secs(181));
        assert!(g.time_expired());
        assert_eq!(g.remaining_secs(), Some(0));
        g.finish_time_up();
        assert!(g.game_over);
        assert!(g.time_up);
        assert!(g
            .result_note
            .as_deref()
            .unwrap_or("")
            .contains("Время вышло"));
        let _ = fs::remove_file(&g.save_path);

        // Infinite mode: timeout is a Time Attack summary.
        let mut inf = test_game(2, 0);
        inf.time_limit = 180;
        inf.reveal(0, 0);
        inf.started_at = Some(Instant::now() - Duration::from_secs(181));
        inf.finish_time_up();
        assert!(inf.time_up);
        assert!(inf
            .result_note
            .as_deref()
            .unwrap_or("")
            .contains("Time Attack"));
        let _ = fs::remove_file(&inf.save_path);
    }

    #[test]
    fn soft_fog_hides_only_far_open_numbers() {
        let mut g = test_game(99, 0);
        g.safe_zone = Some((1000, 1000));
        let mut found = None;
        for y in -100..100 {
            for x in -100..100 {
                if !g.is_mine(x, y) && g.count_mines(x, y) > 0 {
                    found = Some((x, y));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let (x, y) = found.expect("no numbered cell");
        g.generated.insert((x, y));
        g.revealed.insert((x, y));
        g.fog = true;

        g.hover = Some((x + 8, y));
        assert_eq!(get_cell_view(&g, x, y, false, None).0, Some("·"));
        g.hover = Some((x + 7, y));
        let near = get_cell_view(&g, x, y, false, None).0;
        assert_ne!(near, Some("·"));
        assert!(near.is_some());

        // Falls back to the last click when the cursor is not over the board.
        g.hover = None;
        g.last_click = Some((x, y + 8));
        assert_eq!(get_cell_view(&g, x, y, false, None).0, Some("·"));
        g.last_click = Some((x, y + 7));
        assert_ne!(get_cell_view(&g, x, y, false, None).0, Some("·"));
    }

    #[test]
    fn density_controls_mine_frequency_and_best_rule() {
        let mut counts = Vec::new();
        for density in [12u8, 15, 20] {
            let mut g = finite_test_game(12345, 40, 40, density);
            g.safe_zone = Some((1000, 1000));
            let mut mines = 0usize;
            for y in 0..40 {
                for x in 0..40 {
                    if g.is_mine(x, y) {
                        mines += 1;
                    }
                }
            }
            let expected = 1600 * density as usize / 100;
            assert!(
                (mines as i64 - expected as i64).abs() <= (expected as i64 / 4 + 5),
                "density {} produced {} mines (expected ~{})",
                density,
                mines,
                expected
            );
            counts.push(mines);
        }
        assert!(counts[0] < counts[1] && counts[1] < counts[2]);

        // 12% infinite runs count toward total_opened but never raise best.
        let mut low = test_game(7, 0);
        low.density = 12;
        low.reveal(0, 0);
        assert!(low.total_opened > 0);
        assert_eq!(low.best, 0);
        let _ = fs::remove_file(&low.save_path);

        let mut normal = test_game(7, 0);
        normal.density = 15;
        normal.reveal(0, 0);
        assert_eq!(normal.best, normal.revealed.len());
        let _ = fs::remove_file(&normal.save_path);
    }

    #[test]
    fn keyboard_cursor_moves_and_camera_autofollows() {
        let mut g = test_game(1, 0);
        g.scale = 2; // 2x1 cells
        g.board_inner = Rect::new(0, 0, 20, 10); // 10x10 visible cells
        g.camera = (0, 0);
        g.hover = Some((5, 5));

        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert_eq!(g.hover, Some((6, 5)));
        assert_eq!(g.camera, (0, 0));

        // RU 'в' (d): cursor reaches 7, which is 2 cells from the right edge.
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('в'), KeyModifiers::NONE),
        );
        assert_eq!(g.hover, Some((7, 5)));
        assert_eq!(g.camera, (1, 0));

        // RU 'ц' (w) and 'ы' (s) move the cursor vertically by 1.
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('ц'), KeyModifiers::NONE),
        );
        assert_eq!(g.hover, Some((7, 4)));
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('ы'), KeyModifiers::NONE),
        );
        assert_eq!(g.hover, Some((7, 5)));
        // RU 'ф' (a) moves left.
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('ф'), KeyModifiers::NONE),
        );
        assert_eq!(g.hover, Some((6, 5)));

        // Shift+RU 'ы' moves camera by 5 and leaves the cursor in place.
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('ы'), KeyModifiers::SHIFT),
        );
        assert_eq!(g.hover, Some((6, 5)));
        assert_eq!(g.camera.1, 5);

        // c/Home centers camera and returns cursor to the start point.
        g.safe_zone = Some((3, 4));
        handle_key(&mut g, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(g.hover, Some((3, 4)));
        assert_eq!(g.visible_center(), (3, 4));

        // Auto-follow clamps right edge margin to 3 cells.
        g.camera = (0, 0);
        g.hover = Some((9, 5));
        handle_key(&mut g, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(g.hover, Some((10, 5)));
        assert_eq!(g.camera.0, 4);
        assert_eq!((g.camera.0 + 9) - 10, 3);
    }

    #[test]
    fn keyboard_actions_and_ru_layout() {
        let mut g = test_game(7, 0);
        g.hover = Some((0, 0));
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        );
        assert_eq!(g.safe_zone, Some((0, 0)));
        assert!(g.revealed.contains(&(0, 0)));

        // RU 'у' (e) opens a closed safe cell under the cursor.
        let mut closed: Vec<(i32, i32)> = g
            .generated
            .iter()
            .copied()
            .filter(|&(x, y)| !g.revealed.contains(&(x, y)) && !g.is_mine(x, y))
            .collect();
        closed.sort_unstable();
        let (ox, oy) = closed[0];
        g.hover = Some((ox, oy));
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('у'), KeyModifiers::NONE),
        );
        assert!(g.revealed.contains(&(ox, oy)));

        // RU 'а' (f) toggles a flag; EN f removes it; no_flags blocks it.
        let mut closed: Vec<(i32, i32)> = g
            .generated
            .iter()
            .copied()
            .filter(|&(x, y)| !g.revealed.contains(&(x, y)))
            .collect();
        closed.sort_unstable();
        let (fx, fy) = closed[0];
        g.hover = Some((fx, fy));
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('а'), KeyModifiers::NONE),
        );
        assert!(g.flagged.contains(&(fx, fy)));
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE),
        );
        assert!(!g.flagged.contains(&(fx, fy)));
        g.no_flags = true;
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('а'), KeyModifiers::NONE),
        );
        assert!(!g.flagged.contains(&(fx, fy)));
        g.no_flags = false;

        // Keyboard chord on an open numbered cell.
        let mut cg = test_game(99, 0);
        cg.safe_zone = Some((1000, 1000));
        let mut found = None;
        'outer: for y in -100..100 {
            for x in -100..100 {
                if !cg.is_mine(x, y) && cg.count_mines(x, y) > 0 {
                    let mut has_mine = false;
                    let mut has_safe = false;
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            if cg.is_mine(x + dx, y + dy) {
                                has_mine = true;
                            } else {
                                has_safe = true;
                            }
                        }
                    }
                    if has_mine && has_safe {
                        found = Some((x, y));
                        break 'outer;
                    }
                }
            }
        }
        let (cx, cy) = found.expect("no chord cell");
        for dy in -2..=2 {
            for dx in -2..=2 {
                cg.generated.insert((cx + dx, cy + dy));
            }
        }
        let neighbors: Vec<(i32, i32)> = (-1..=1)
            .flat_map(|dy| (-1..=1).map(move |dx| (cx + dx, cy + dy)))
            .filter(|&(nx, ny)| (nx, ny) != (cx, cy))
            .collect();
        let mine_neighbors: Vec<(i32, i32)> = neighbors
            .iter()
            .copied()
            .filter(|&(nx, ny)| cg.is_mine(nx, ny))
            .collect();
        let safe_neighbors: Vec<(i32, i32)> = neighbors
            .iter()
            .copied()
            .filter(|&(nx, ny)| !cg.is_mine(nx, ny))
            .collect();
        cg.revealed.insert((cx, cy));
        for &m in &mine_neighbors {
            cg.flagged.insert(m);
        }
        cg.hover = Some((cx, cy));
        handle_key(&mut cg, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        for &s in &safe_neighbors {
            assert!(cg.revealed.contains(&s));
        }
    }

    #[test]
    fn game_over_tab_toggles_and_space_does_not() {
        let mut g = test_game(1, 0);
        g.game_over = true;
        g.popup_visible = true;
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
        );
        assert!(g.popup_visible);
        handle_key(&mut g, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(!g.popup_visible);

        // With the popup hidden, board navigation works again.
        g.scale = 2;
        g.board_inner = Rect::new(0, 0, 20, 10);
        g.camera = (0, 0);
        g.hover = Some((5, 5));
        handle_key(
            &mut g,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert_eq!(g.hover, Some((6, 5)));

        // With the popup open, arrows steer the gallery/art, not the cursor.
        handle_key(&mut g, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(g.popup_visible);
        let viewed = g.viewed_idx;
        let hover = g.hover;
        handle_key(&mut g, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(g.hover, hover);
        assert_ne!(g.viewed_idx, viewed);
    }

    #[test]
    fn mouse_takes_cursor_only_on_real_move_or_click() {
        let mut g = test_game(1, 0);
        g.scale = 2; // 2x1 cells
        g.board_inner = Rect::new(0, 0, 40, 20);
        g.camera = (0, 0);
        g.hover = Some((3, 3));

        // Scroll moves the camera, not the cursor.
        handle_mouse(
            &mut g,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 10,
                row: 4,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(g.hover, Some((3, 3)));

        // Real movement over cell (5,4) takes the cursor.
        g.camera = (0, 0);
        handle_mouse(
            &mut g,
            MouseEvent {
                kind: MouseEventKind::Moved,
                column: 10,
                row: 4,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(g.hover, Some((5, 4)));

        // Click over cell (1,1) takes the cursor there.
        g.camera = (0, 0);
        handle_mouse(
            &mut g,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                row: 1,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(g.hover, Some((1, 1)));
    }

    #[test]
    fn flagged_closed_cell_keeps_shade_and_overlays_flag() {
        let mut g = test_game(5, 0);
        let (x, y) = *g
            .generated
            .iter()
            .find(|&&(cx, cy)| !g.is_mine(cx, cy))
            .expect("no safe generated cell");
        assert!(!g.revealed.contains(&(x, y)));

        // Обычная закрытая клетка: заливка и цвет по чётности.
        let (glyph, fill, fill_style, glyph_style) = get_cell_view(&g, x, y, false, None);
        assert_eq!(glyph, None);
        assert_eq!(fill, '░');
        assert!(glyph_style.is_none());
        let parity = (x as i64 + y as i64).rem_euclid(2) == 1;
        let expected_fg = if parity {
            Color::Indexed(241)
        } else {
            Color::Indexed(238)
        };
        assert_eq!(fill_style.fg, Some(expected_fg));

        // С флагом клетка сохраняет ту же заливку `░` и тот же цвет,
        // а глиф рисуется поверх отдельным жёлтым стилем.
        g.flagged.insert((x, y));
        let (glyph, fill, fill_style, glyph_style) = get_cell_view(&g, x, y, false, None);
        assert_eq!(glyph, Some("⚑"));
        assert_eq!(fill, '░');
        assert_eq!(fill_style.fg, Some(expected_fg));
        let glyph_style = glyph_style.expect("flag must have its own glyph style");
        assert_eq!(glyph_style.fg, Some(Color::Yellow));

        // Неверный флаг на GAME OVER: красный крест поверх той же заливки.
        g.game_over = true;
        let (glyph, fill, fill_style, glyph_style) = get_cell_view(&g, x, y, false, None);
        assert_eq!(glyph, Some("✕"));
        assert_eq!(fill, '░');
        assert_eq!(fill_style.fg, Some(expected_fg));
        assert_eq!(
            glyph_style.expect("wrong flag glyph style").fg,
            Some(Color::Red)
        );

        // Открытая клетка по-прежнему без заливки `░`.
        g.game_over = false;
        g.flagged.clear();
        g.revealed.insert((x, y));
        let (_, fill, _, _) = get_cell_view(&g, x, y, false, None);
        assert_eq!(fill, ' ');
    }

    #[test]
    fn join_target_prefers_manual_input_and_falls_back_to_selected() {
        let hosts = vec![
            DiscoveredHost {
                addr: "192.168.0.158:7777".parse().unwrap(),
                name: "fedora".to_string(),
                last_seen: Instant::now(),
            },
            DiscoveredHost {
                addr: "192.168.0.192:7777".parse().unwrap(),
                name: "home-pc".to_string(),
                last_seen: Instant::now(),
            },
        ];
        assert_eq!(join_target("", &hosts, 1), "192.168.0.192:7777");
        assert_eq!(join_target("   ", &hosts, 0), "192.168.0.158:7777");
        assert_eq!(join_target("10.0.0.5:9000", &hosts, 1), "10.0.0.5:9000");
        assert_eq!(join_target("", &[], 0), "");
        assert_eq!(join_target("", &hosts, 99), "");
    }

    #[test]
    fn drag_accumulates_delta_across_scales() {
        for scale in MIN_SCALE..=MAX_SCALE {
            let (cell_w, cell_h) = cell_size(scale);
            let mut g = test_game(1, 0);
            g.scale = scale;
            g.camera = (0, 0);
            g.dragging = Some(Drag::new(100, 50));

            g.apply_drag(100 + cell_w / 2, 50 + cell_h / 2);
            assert_eq!(g.camera, (0, 0), "scale {}", scale);

            for step in 1..=(cell_w - cell_w / 2) {
                g.apply_drag(100 + cell_w / 2 + step, 50 + cell_h / 2);
            }
            for step in 1..=(cell_h - cell_h / 2) {
                g.apply_drag(100 + cell_w, 50 + cell_h / 2 + step);
            }
            assert_eq!(g.camera, (-1, -1), "scale {}", scale);

            g.apply_drag(100 + cell_w * 2, 50 + cell_h * 2);
            assert_eq!(g.camera, (-2, -2), "scale {}", scale);

            let drag = g.dragging.unwrap();
            assert_eq!(
                (drag.last_col, drag.last_row),
                (100 + cell_w * 2, 50 + cell_h * 2)
            );
            assert!(drag.acc_x.abs() < cell_w as i32);
            assert!(drag.acc_y.abs() < cell_h as i32);
        }
    }
}
