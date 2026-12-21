// src/main.rs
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
    widgets::{Block, Borders, Clear, Paragraph},
    Frame, Terminal,
};
use std::{
    collections::{HashSet, VecDeque},
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const BEST_FILE: &str = ".infinite-minesweeper-best";
const DEFAULT_SCALE: u8 = 2;
const MIN_SCALE: u8 = 1;
const MAX_SCALE: u8 = 4;
const SCROLL_STEP: i32 = 3;
const FAST_STEP: i32 = 5;
const GAME_W: u16 = 96;
const GAME_H: u16 = 38;
const SPACES: &str = "        ";

const NUM_GLYPHS: [&str; 8] = ["1", "2", "3", "4", "5", "6", "7", "8"];

fn cell_size(scale: u8) -> (u16, u16) {
    let s = scale.clamp(MIN_SCALE, MAX_SCALE) as u16;
    (2 * s, s)
}

fn game_area(area: Rect) -> Rect {
    let w = GAME_W.min(area.width);
    let h = GAME_H.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn best_path() -> PathBuf {
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok())
        .unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(BEST_FILE)
}

fn load_best_from(path: &std::path::Path) -> usize {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn save_best_to(path: &std::path::Path, n: usize) {
    let _ = fs::write(path, n.to_string());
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

const FOX: &str = r#"      /\___/\
      (  • •  )  увы...
      (  =^=  )  ты наступил
        (  )    на мину.
       _(  )_
      (__| |__)"#;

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
    revealed: HashSet<(i32, i32)>,
    flagged: HashSet<(i32, i32)>,
    safe_zone: Option<(i32, i32)>,
    exploded: Option<(i32, i32)>,
    dragging: Option<Drag>,
    game_over: bool,
    popup_visible: bool,
    board_inner: Rect,
    hover: Option<(i32, i32)>,
    pressed: Option<(i32, i32, MouseButton)>,
    best: usize,
    best_path: PathBuf,
}

impl Game {
    fn new() -> Self {
        let path = best_path();
        let best = load_best_from(&path);
        Self::with_seed_at(random_seed(), best, path)
    }

    fn with_seed_at(seed: u64, best: usize, best_path: PathBuf) -> Self {
        Self {
            seed,
            scale: DEFAULT_SCALE,
            camera: (0, 0),
            revealed: HashSet::new(),
            flagged: HashSet::new(),
            safe_zone: None,
            exploded: None,
            dragging: None,
            game_over: false,
            popup_visible: false,
            board_inner: Rect::default(),
            hover: None,
            pressed: None,
            best,
            best_path,
        }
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

    fn reveal(&mut self, x: i32, y: i32) {
        if self.game_over || self.revealed.contains(&(x, y)) || self.flagged.contains(&(x, y)) {
            return;
        }
        if self.safe_zone.is_none() {
            self.safe_zone = Some((x, y));
        }
        if self.is_mine(x, y) {
            self.exploded = Some((x, y));
            self.game_over = true;
            self.popup_visible = true;
            self.pressed = None;
            self.update_best();
            save_best_to(&self.best_path, self.best);
            return;
        }

        let mut queue = VecDeque::new();
        if self.revealed.insert((x, y)) {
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
                        queue.push_back((nx, ny));
                    }
                }
            }
        }
        self.update_best();
    }

    fn toggle_flag(&mut self, x: i32, y: i32) {
        if self.game_over || self.revealed.contains(&(x, y)) {
            return;
        }
        if !self.flagged.remove(&(x, y)) {
            self.flagged.insert((x, y));
        }
    }

    fn chord(&mut self, x: i32, y: i32) {
        if self.game_over || !self.revealed.contains(&(x, y)) || self.is_mine(x, y) {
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
) -> (Option<&'static str>, Style) {
    let parity = (x as i64 + y as i64).rem_euclid(2) == 1;
    let is_revealed = game.revealed.contains(&(x, y));
    let is_flagged = game.flagged.contains(&(x, y));
    let is_mine = game.is_mine(x, y);

    let bg = if is_revealed {
        if parity {
            Color::Indexed(235)
        } else {
            Color::Indexed(234)
        }
    } else if parity {
        Color::Indexed(240)
    } else {
        Color::Indexed(238)
    };

    let mut style = Style::default().bg(bg);
    if is_hover {
        style = style.bg(Color::Indexed(244));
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
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        );
    }

    if is_flagged && !is_revealed {
        if game.game_over && !is_mine {
            return (Some("✕"), style.fg(Color::Red).add_modifier(Modifier::BOLD));
        }
        return (
            Some("⚑"),
            style.fg(Color::Yellow).add_modifier(Modifier::BOLD),
        );
    }

    if is_revealed {
        if is_mine {
            return (Some("●"), style.fg(Color::Red).add_modifier(Modifier::BOLD));
        }
        let mines = game.count_mines(x, y);
        if mines == 0 {
            return (None, style);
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
        return (Some(glyph), style.fg(color).add_modifier(Modifier::BOLD));
    }

    if game.game_over && is_mine {
        return (Some("●"), style.fg(Color::Red).add_modifier(Modifier::BOLD));
    }

    (None, style)
}

fn cell_at(game: &Game, column: u16, row: u16) -> Option<(i32, i32)> {
    let (cell_w, cell_h) = cell_size(game.scale);
    let inner = game.board_inner;
    let ix = column as i32 - inner.x as i32;
    let iy = row as i32 - inner.y as i32;
    if ix < 0 || iy < 0 {
        return None;
    }
    let usable_w = (inner.width / cell_w) * cell_w;
    let usable_h = (inner.height / cell_h) * cell_h;
    if ix >= usable_w as i32 || iy >= usable_h as i32 {
        return None;
    }
    let gx = game.camera.0.wrapping_add(ix / cell_w as i32);
    let gy = game.camera.1.wrapping_add(iy / cell_h as i32);
    Some((gx, gy))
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
            save_best_to(&game.best_path, game.best);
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
    let cell = cell_at(game, me.column, me.row);
    game.hover = cell;

    match me.kind {
        MouseEventKind::ScrollUp => {
            if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_sub(SCROLL_STEP);
            }
            game.hover = cell_at(game, me.column, me.row);
            return;
        }
        MouseEventKind::ScrollDown => {
            if me.modifiers.contains(KeyModifiers::SHIFT) {
                game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            } else {
                game.camera.1 = game.camera.1.wrapping_add(SCROLL_STEP);
            }
            game.hover = cell_at(game, me.column, me.row);
            return;
        }
        MouseEventKind::ScrollLeft => {
            game.camera.0 = game.camera.0.wrapping_sub(SCROLL_STEP);
            game.hover = cell_at(game, me.column, me.row);
            return;
        }
        MouseEventKind::ScrollRight => {
            game.camera.0 = game.camera.0.wrapping_add(SCROLL_STEP);
            game.hover = cell_at(game, me.column, me.row);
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
            game.hover = cell_at(game, me.column, me.row);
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
    let area = game_area(f.area());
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
    let cols = inner.width / cell_w;
    let rows = inner.height / cell_h;
    let glyph_row = if cell_h <= 2 { 0 } else { cell_h / 2 };
    let left_pad = (cell_w as usize - 1) / 2;
    let right_pad = cell_w as usize - 1 - left_pad;

    let mut lines = Vec::with_capacity((rows * cell_h) as usize);
    for cy in 0..rows {
        let gy = game.camera.1.wrapping_add(cy as i32);
        let mut views = Vec::with_capacity(cols as usize);
        for cx in 0..cols {
            let gx = game.camera.0.wrapping_add(cx as i32);
            let is_hover = game.hover == Some((gx, gy));
            let hint = if chord_cells.contains(&(gx, gy)) {
                chord_ok
            } else {
                None
            };
            views.push(get_cell_view(game, gx, gy, is_hover, hint));
        }

        for sy in 0..cell_h {
            let mut spans = Vec::with_capacity(cols as usize);
            for &(glyph, style) in &views {
                let glyph = if sy == glyph_row { glyph } else { None };
                match glyph {
                    Some(g) => {
                        if left_pad > 0 {
                            spans.push(Span::styled(&SPACES[..left_pad], style));
                        }
                        spans.push(Span::styled(g, style));
                        if right_pad > 0 {
                            spans.push(Span::styled(&SPACES[..right_pad], style));
                        }
                    }
                    None => spans.push(Span::styled(&SPACES[..cell_w as usize], style)),
                }
            }
            lines.push(Line::from(spans));
        }
    }
    f.render_widget(Paragraph::new(Text::from(lines)), inner);

    if game.game_over && game.popup_visible {
        let w = 40.min(inner.width);
        let h = 14.min(inner.height);
        if w > 0 && h > 0 {
            let cx = inner.x + (inner.width - w) / 2;
            let cy = inner.y + (inner.height - h) / 2;
            let popup_area = Rect::new(cx, cy, w, h);

            f.render_widget(Clear, popup_area);

            let bg_style = Style::default().bg(Color::Indexed(236));
            let border = Block::default()
                .borders(Borders::ALL)
                .title(" GAME OVER ")
                .title_alignment(Alignment::Center)
                .border_style(Style::default().fg(Color::Red))
                .style(bg_style);

            let fox_lines: Vec<Line> = FOX
                .lines()
                .map(|l| Line::from(Span::styled(l.to_string(), Style::default().fg(Color::Red))))
                .collect();

            let mut popup_lines = vec![Line::from("")];
            popup_lines.extend(fox_lines);
            popup_lines.push(Line::from(""));
            popup_lines.push(Line::from(vec![
                Span::styled("  открыто: ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{}", game.revealed.len()),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            popup_lines.push(Line::from(vec![
                Span::styled("  рекорд:  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{}", game.best),
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            popup_lines.push(Line::from(""));
            popup_lines.push(Line::from(Span::styled(
                "  [r] рестарт   [q] выход",
                Style::default().fg(Color::DarkGray),
            )));

            let popup_text = Paragraph::new(Text::from(popup_lines))
                .alignment(Alignment::Left)
                .style(bg_style)
                .block(border);
            f.render_widget(popup_text, popup_area);
        }
    }

    let help = Paragraph::new(
        " WASD: камера | ЛКМ: открыть/аккорд | ПКМ: флаг | СКМ: drag | +/-: зум | r: рестарт | q: выход ",
    )
    .style(Style::default().fg(Color::DarkGray));
    f.render_widget(help, chunks[2]);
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
    save_best_to(&game.best_path, game.best);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_best_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "infinite-minesweeper-test-{}-{}-{}.best",
            std::process::id(),
            tag,
            nanos
        ))
    }

    fn test_game(seed: u64, best: usize) -> Game {
        Game::with_seed_at(seed, best, temp_best_path("game"))
    }

    fn find_zero_cell(game: &Game) -> (i32, i32) {
        for y in -100..100 {
            for x in -100..100 {
                if !game.is_mine(x, y) && game.count_mines(x, y) == 0 {
                    return (x, y);
                }
            }
        }
        panic!("no zero cell found");
    }

    #[test]
    fn safe_zone_protects_first_click_area() {
        let mut g = test_game(0x1234_5678, 0);
        assert_eq!(g.safe_zone, None);
        g.reveal(10, 20);
        assert_eq!(g.safe_zone, Some((10, 20)));
        for dy in -1..=1 {
            for dx in -1..=1 {
                assert!(
                    !g.is_mine(10 + dx, 20 + dy),
                    "safe cell ({}, {}) must not be a mine",
                    10 + dx,
                    20 + dy
                );
            }
        }
        assert!(g.revealed.contains(&(10, 20)));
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
        let (x, y) = find_zero_cell(&g);
        g.reveal(x, y);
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
    fn best_file_roundtrip() {
        let path = temp_best_path("roundtrip");
        assert_eq!(load_best_from(&path), 0);
        save_best_to(&path, 17);
        assert_eq!(load_best_from(&path), 17);
        save_best_to(&path, 42);
        assert_eq!(load_best_from(&path), 42);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn best_ignores_exploded_mine() {
        let path = temp_best_path("best");
        let mut g = Game::with_seed_at(2024, 0, path.clone());
        g.safe_zone = Some((500, 500));

        let mut safe_cell = None;
        'find_safe: for y in -200..200 {
            for x in -200..200 {
                if !g.is_mine(x, y) {
                    safe_cell = Some((x, y));
                    break 'find_safe;
                }
            }
        }
        let (sx, sy) = safe_cell.expect("no safe cell found");
        g.reveal(sx, sy);
        let opened = g.revealed.len();
        assert!(opened >= 1);
        assert_eq!(g.best, opened);

        let mut mine = None;
        'find_mine: for y in -200..200 {
            for x in -200..200 {
                if g.is_mine(x, y) && !g.flagged.contains(&(x, y)) && !g.revealed.contains(&(x, y))
                {
                    mine = Some((x, y));
                    break 'find_mine;
                }
            }
        }
        let (mx, my) = mine.expect("no mine found");
        g.reveal(mx, my);

        assert!(g.game_over);
        assert_eq!(g.exploded, Some((mx, my)));
        assert!(!g.revealed.contains(&(mx, my)));
        assert_eq!(g.revealed.len(), opened);
        assert_eq!(g.best, opened);
        assert_eq!(g.best, g.revealed.len());
        assert_eq!(load_best_from(&path), opened);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn cell_at_maps_coordinates_for_all_scales() {
        for scale in MIN_SCALE..=MAX_SCALE {
            let (cell_w, cell_h) = cell_size(scale);
            let mut g = test_game(1, 0);
            g.scale = scale;
            g.camera = (3, -2);
            let inner = Rect::new(10, 5, cell_w * 4 - 1, cell_h * 3 - 1);
            g.board_inner = inner;

            assert_eq!(cell_at(&g, inner.x, inner.y), Some((3, -2)));
            let col2_x = inner.x + cell_w * 2 + (cell_w - 1);
            let row1_y = inner.y + cell_h + (cell_h - 1);
            assert_eq!(cell_at(&g, col2_x, row1_y), Some((5, -1)));

            // Partial trailing cells on the right/bottom are rejected.
            assert_eq!(cell_at(&g, inner.x + cell_w * 3, inner.y), None);
            assert_eq!(cell_at(&g, inner.x, inner.y + cell_h * 2), None);
            // Outside the board inner area is rejected.
            assert_eq!(cell_at(&g, inner.x - 1, inner.y), None);
            assert_eq!(cell_at(&g, inner.x, inner.y - 1), None);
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

            // Less than one cell: camera must not move yet.
            g.apply_drag(100 + cell_w / 2, 50 + cell_h / 2);
            assert_eq!(g.camera, (0, 0), "scale {}", scale);

            // Finish the first cell in several small mouse events.
            for step in 1..=(cell_w - cell_w / 2) {
                g.apply_drag(100 + cell_w / 2 + step, 50 + cell_h / 2);
            }
            for step in 1..=(cell_h - cell_h / 2) {
                g.apply_drag(100 + cell_w, 50 + cell_h / 2 + step);
            }
            assert_eq!(g.camera, (-1, -1), "scale {}", scale);

            // One more full cell moves the camera by exactly one cell.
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
