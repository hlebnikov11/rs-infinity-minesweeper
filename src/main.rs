// src/main.rs
mod arts;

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
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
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
}

fn starting_generated() -> HashSet<(i32, i32)> {
    let mut generated = HashSet::new();
    for y in -1..=1 {
        for x in -1..=1 {
            generated.insert((x, y));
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
            generated: starting_generated(),
            revealed: HashSet::new(),
            flagged: HashSet::new(),
            safe_zone: None,
            exploded: None,
            dragging: None,
            game_over: false,
            popup_visible: false,
            needs_center: true,
            board_inner: Rect::default(),
            hover: None,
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
        if let Some(safe) = self.safe_zone {
            if (x as i64 - safe.0 as i64).abs() <= 1 && (y as i64 - safe.1 as i64).abs() <= 1 {
                return false;
            }
        }
        let key = ((x as u32 as u64) << 32) | (y as u32 as u64);
        let h = splitmix64(self.seed ^ splitmix64(key));
        (h % 100) < 15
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

    fn finish_game_over(&mut self) {
        self.game_over = true;
        self.popup_visible = true;
        self.pressed = None;
        self.update_best();
        if !arts::is_unlocked(self.selected_idx, self.best, self.total_opened) {
            self.selected_idx = (0..CHARACTERS.len())
                .find(|&i| arts::is_unlocked(i, self.best, self.total_opened))
                .unwrap_or(0);
        }
        self.viewed_idx = self.selected_idx;
        self.art_scroll = 0;
        self.save_progress();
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
                self.generated
                    .insert((cx.wrapping_add(dx), cy.wrapping_add(dy)));
            }
        }
    }

    fn reveal(&mut self, x: i32, y: i32) {
        if self.game_over
            || !self.generated.contains(&(x, y))
            || self.revealed.contains(&(x, y))
            || self.flagged.contains(&(x, y))
        {
            return;
        }
        if self.safe_zone.is_none() {
            self.safe_zone = Some((x, y));
        }
        if self.is_mine(x, y) {
            self.exploded = Some((x, y));
            self.finish_game_over();
            return;
        }

        let before = self.revealed.len();
        let mut queue = VecDeque::new();
        if self.revealed.insert((x, y)) {
            self.generate_around(x, y, 2);
            queue.push_back((x, y));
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
                    if !self.flagged.contains(&(nx, ny)) && self.revealed.insert((nx, ny)) {
                        self.generate_around(nx, ny, 2);
                        queue.push_back((nx, ny));
                    }
                }
            }
        }
        let newly = self.revealed.len().saturating_sub(before);
        self.total_opened = self.total_opened.saturating_add(newly);
        self.update_best();
        self.check_unlocks();
    }

    fn toggle_flag(&mut self, x: i32, y: i32) {
        if self.game_over || !self.generated.contains(&(x, y)) || self.revealed.contains(&(x, y)) {
            return;
        }
        if !self.flagged.remove(&(x, y)) {
            self.flagged.insert((x, y));
        }
    }

    fn chord(&mut self, x: i32, y: i32) {
        if self.game_over
            || !self.generated.contains(&(x, y))
            || !self.revealed.contains(&(x, y))
            || self.is_mine(x, y)
        {
            return;
        }
        let mines = self.count_mines(x, y);
        if mines == 0 {
            return;
        }

        let mut flag_count = 0;
        let mut neighbors = Vec::new();

        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let (nx, ny) = (x.wrapping_add(dx), y.wrapping_add(dy));
                if self.flagged.contains(&(nx, ny)) {
                    flag_count += 1;
                } else if !self.revealed.contains(&(nx, ny)) {
                    neighbors.push((nx, ny));
                }
            }
        }

        if flag_count == mines {
            for (nx, ny) in neighbors {
                self.reveal(nx, ny);
            }
        }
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
                if self.flagged.contains(&(nx, ny)) {
                    flags += 1;
                } else if !self.revealed.contains(&(nx, ny)) {
                    closed.push((nx, ny));
                }
            }
        }
        (mines, flags, closed)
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
            self.recenter((0, 0));
            self.needs_center = false;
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
) -> (Option<&'static str>, char, Style) {
    if !game.generated.contains(&(x, y)) {
        return (None, ' ', Style::default());
    }
    let parity = (x as i64 + y as i64).rem_euclid(2) == 1;
    let is_revealed = game.revealed.contains(&(x, y));
    let is_flagged = game.flagged.contains(&(x, y));
    let is_mine = game.is_mine(x, y);

    let mut style = Style::default();
    if is_hover {
        style = style.bg(Color::Indexed(237));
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
        );
    }

    if is_flagged && !is_revealed {
        if game.game_over && !is_mine {
            return (
                Some("✕"),
                ' ',
                style.fg(Color::Red).add_modifier(Modifier::BOLD),
            );
        }
        return (
            Some("⚑"),
            ' ',
            style.fg(Color::Yellow).add_modifier(Modifier::BOLD),
        );
    }

    if is_revealed {
        if is_mine {
            return (
                Some("●"),
                ' ',
                style.fg(Color::Red).add_modifier(Modifier::BOLD),
            );
        }
        let mines = game.count_mines(x, y);
        if mines == 0 {
            return (None, ' ', style);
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
        );
    }

    if game.game_over && is_mine {
        return (
            Some("●"),
            ' ',
            style.fg(Color::Red).add_modifier(Modifier::BOLD),
        );
    }

    let fg = if parity {
        Color::Indexed(241)
    } else {
        Color::Indexed(238)
    };
    (None, '░', style.fg(fg))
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

fn handle_key(game: &mut Game, key: KeyEvent) -> bool {
    if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return false;
    }
    let raw_ctrl_c = matches!(key.code, KeyCode::Char('\u{3}'));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL) || raw_ctrl_c;
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let step = if shift { FAST_STEP } else { 1 };

    match normalize_key_code(key.code) {
        KeyCode::Char('c') if ctrl => true,
        KeyCode::Char('q') | KeyCode::Esc => true,
        KeyCode::Char('r') => {
            game.save_progress();
            *game = Game::new();
            false
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            game.zoom_in();
            false
        }
        KeyCode::Char('-') | KeyCode::Char('_') => {
            game.zoom_out();
            false
        }
        KeyCode::Tab | KeyCode::Char(' ') if game.game_over => {
            game.popup_visible = !game.popup_visible;
            false
        }
        KeyCode::Char('a') | KeyCode::Left if game.game_over && game.popup_visible => {
            game.view_character(-1);
            false
        }
        KeyCode::Char('d') | KeyCode::Right if game.game_over && game.popup_visible => {
            game.view_character(1);
            false
        }
        KeyCode::Char('w') | KeyCode::Up
            if game.game_over && game.popup_visible && game.art_max_scroll > 0 =>
        {
            game.art_scroll = game.art_scroll.saturating_sub(1);
            false
        }
        KeyCode::Char('s') | KeyCode::Down
            if game.game_over && game.popup_visible && game.art_max_scroll > 0 =>
        {
            game.art_scroll = (game.art_scroll + 1).min(game.art_max_scroll);
            false
        }
        KeyCode::Char('w') | KeyCode::Up => {
            game.camera.1 = game.camera.1.wrapping_sub(step);
            false
        }
        KeyCode::Char('s') | KeyCode::Down => {
            game.camera.1 = game.camera.1.wrapping_add(step);
            false
        }
        KeyCode::Char('a') | KeyCode::Left => {
            game.camera.0 = game.camera.0.wrapping_sub(step);
            false
        }
        KeyCode::Char('d') | KeyCode::Right => {
            game.camera.0 = game.camera.0.wrapping_add(step);
            false
        }
        KeyCode::Char('c') | KeyCode::Home => {
            let target = game.safe_zone.unwrap_or((0, 0));
            game.recenter(target);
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
    let cell = generated_cell_at(game, me.column, me.row);
    game.hover = cell;

    match me.kind {
        MouseEventKind::ScrollUp => {
            if me.modifiers.contains(KeyModifiers::CONTROL) {
                game.zoom_in();
            } else if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_sub(SCROLL_STEP);
            }
            game.hover = generated_cell_at(game, me.column, me.row);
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
            game.hover = generated_cell_at(game, me.column, me.row);
            return;
        }
        MouseEventKind::ScrollLeft => {
            game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            game.hover = generated_cell_at(game, me.column, me.row);
            return;
        }
        MouseEventKind::ScrollRight => {
            game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            game.hover = generated_cell_at(game, me.column, me.row);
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
            game.hover = generated_cell_at(game, me.column, me.row);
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
                if game.revealed.contains(&(gx, gy)) {
                    if !game.is_mine(gx, gy) && game.count_mines(gx, gy) > 0 {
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
                if game.revealed.contains(&(gx, gy)) {
                    if !game.is_mine(gx, gy) && game.count_mines(gx, gy) > 0 {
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

    let status = Line::from(vec![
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
    ]);
    f.render_widget(Paragraph::new(status), chunks[0]);

    let block = Block::bordered()
        .title(" MINESWEEPER ")
        .title_alignment(Alignment::Center)
        .border_style(Style::default().fg(Color::DarkGray));
    let inner = block.inner(chunks[1]);
    game.board_inner = inner;
    game.center_start_if_needed();
    f.render_widget(block, chunks[1]);

    let chord_cells: HashSet<(i32, i32)> = if let Some((px, py, _)) = game.pressed {
        if game.revealed.contains(&(px, py)) && !game.is_mine(px, py) {
            let (_, _, closed) = game.chord_neighbors(px, py);
            closed.into_iter().collect()
        } else {
            HashSet::new()
        }
    } else {
        HashSet::new()
    };

    let chord_ok = if let Some((px, py, _)) = game.pressed {
        if game.revealed.contains(&(px, py)) && !game.is_mine(px, py) {
            let (mines, flags, _) = game.chord_neighbors(px, py);
            Some(flags == mines)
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
            let (glyph, fill, style) = get_cell_view(game, gx, gy, is_hover, hint);

            let glyph_pos = left_pad as u16;
            let mut rendered_glyph = false;
            if sub_y == glyph_row && col_in_cell == 0 {
                if let Some(g) = glyph {
                    if glyph_pos < seg_w {
                        let before = glyph_pos as usize;
                        if before > 0 {
                            spans.push(Span::styled(BLANK[before], style));
                        }
                        spans.push(Span::styled(g, style));
                        let after = seg_w as usize - before - 1;
                        if after > 0 {
                            spans.push(Span::styled(BLANK[after], style));
                        }
                        rendered_glyph = true;
                    }
                }
            }
            if !rendered_glyph {
                let fill_str = if fill == '░' {
                    SHADE[seg_w as usize]
                } else {
                    BLANK[seg_w as usize]
                };
                spans.push(Span::styled(fill_str, style));
            }
            sx += seg_w;
        }
        lines.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(Text::from(lines)), inner);

    let help = Paragraph::new(
        " WASD: камера | ЛКМ: открыть/аккорд | ПКМ: флаг | СКМ: drag | +/-: зум | r: рестарт | q: выход ",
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
    info.push(Line::from(Span::styled(
        " [Tab] поле   [r] рестарт   [q] выход",
        stat_style,
    )));

    let right_para = Paragraph::new(Text::from(info))
        .style(bg_style)
        .wrap(Wrap { trim: false });
    f.render_widget(right_para, right_area);
}

fn run_app(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    game: &mut Game,
) -> io::Result<()> {
    let mut dirty = true;
    loop {
        if dirty {
            terminal.draw(|f| draw_ui(f, game))?;
            dirty = false;
        }

        if event::poll(Duration::from_millis(100))? {
            dirty = true;
            loop {
                match event::read()? {
                    Event::Key(key) => {
                        if handle_key(game, key) {
                            return Ok(());
                        }
                    }
                    Event::Mouse(me) => handle_mouse(game, me),
                    Event::Resize(_, _) => {}
                    _ => {}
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
    let mut game = Game::new();
    let result = run_app(&mut terminal, &mut game);
    game.save_progress();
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
