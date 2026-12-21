// src/main.rs
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, MouseButton,
        MouseEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Paragraph},
    Terminal,
};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io,
    path::PathBuf,
    time::Duration,
};

const BEST_FILE: &str = ".infinite-minesweeper-best";

fn best_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(BEST_FILE)
}

fn load_best() -> usize {
    fs::read_to_string(best_path())
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn save_best(n: usize) {
    let _ = fs::write(best_path(), n.to_string());
}

const FOX: &str = r#"      /\___/\
     (  • •  )  увы...
     (  =^=  )  ты наступил
       (  )    на мину.
      _(  )_
     (__| |__)"#;

struct Game {
    camera: (i32, i32),
    revealed: HashSet<(i32, i32)>,
    flagged: HashSet<(i32, i32)>,
    safe_zone: Option<(i32, i32)>,
    dragging: Option<(u16, u16)>,
    game_over: bool,
    board_inner: Rect,
    hover: Option<(i32, i32)>,
    pressed: Option<(i32, i32)>,
    best: usize,
}

impl Game {
    fn new() -> Self {
        Self {
            camera: (0, 0),
            revealed: HashSet::new(),
            flagged: HashSet::new(),
            safe_zone: None,
            dragging: None,
            game_over: false,
            board_inner: Rect::default(),
            hover: None,
            pressed: None,
            best: load_best(),
        }
    }

    fn is_mine(&self, x: i32, y: i32) -> bool {
        if let Some(safe) = self.safe_zone {
            if (x - safe.0).abs() <= 1 && (y - safe.1).abs() <= 1 {
                return false;
            }
        }
        let mut h = (x as i64).wrapping_mul(374761393) ^ (y as i64).wrapping_mul(668265263);
        h = h.wrapping_mul(1274126177);
        h = h ^ (h >> 13);
        (h.abs() % 100) < 15
    }

    fn count_mines(&self, x: i32, y: i32) -> u8 {
        let mut count = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                if dx != 0 || dy != 0 {
                    if self.is_mine(x + dx, y + dy) {
                        count += 1;
                    }
                }
            }
        }
        count
    }

    fn reveal(&mut self, x: i32, y: i32) {
        if self.game_over || self.revealed.contains(&(x, y)) || self.flagged.contains(&(x, y)) {
            return;
        }
        if self.safe_zone.is_none() {
            self.safe_zone = Some((x, y));
        }
        if self.is_mine(x, y) {
            self.revealed.insert((x, y));
            self.game_over = true;
            let opened = self.revealed.len();
            if opened > self.best {
                self.best = opened;
                save_best(opened);
            }
            return;
        }

        let mut queue = VecDeque::new();
        queue.push_back((x, y));

        while let Some((cx, cy)) = queue.pop_front() {
            if self.revealed.contains(&(cx, cy)) {
                continue;
            }
            self.revealed.insert((cx, cy));

            if self.count_mines(cx, cy) == 0 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let (nx, ny) = (cx + dx, cy + dy);
                        if !self.revealed.contains(&(nx, ny)) && !self.flagged.contains(&(nx, ny)) {
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }
        }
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
                let (nx, ny) = (x + dx, y + dy);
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
                if dx == 0 && dy == 0 { continue; }
                let (nx, ny) = (x + dx, y + dy);
                if self.flagged.contains(&(nx, ny)) {
                    flags += 1;
                } else if !self.revealed.contains(&(nx, ny)) {
                    closed.push((nx, ny));
                }
            }
        }
        (mines, flags, closed)
    }
}

fn get_cell_display(
    game: &Game,
    x: i32,
    y: i32,
    is_hover: bool,
    chord_hint: Option<bool>,
) -> (char, Style) {
    let is_revealed = game.revealed.contains(&(x, y));
    let is_flagged = game.flagged.contains(&(x, y));

    let mut style = Style::default();
    if is_hover {
        style = style.bg(Color::Indexed(238));
    }
    if let Some(ok) = chord_hint {
        style = style.bg(if ok { Color::Indexed(22) } else { Color::Indexed(88) });
    }

    if is_flagged && !is_revealed {
        return ('⚑', style.fg(Color::Yellow).add_modifier(Modifier::BOLD));
    }

    if is_revealed {
        if game.is_mine(x, y) {
            return ('●', style.fg(Color::Red).add_modifier(Modifier::BOLD));
        }
        let mines = game.count_mines(x, y);
        if mines == 0 {
            return (' ', style.fg(Color::DarkGray));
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
        return (
            char::from_digit(mines as u32, 10).unwrap(),
            style.fg(color).add_modifier(Modifier::BOLD),
        );
    }

    ('░', style.fg(Color::DarkGray))
}

fn run_app(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    game: &mut Game,
) -> io::Result<()> {
    loop {
        // Мгновенная обработка всех накопившихся событий
        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Press {
                        match key.code {
                            KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                            KeyCode::Char('r') => *game = Game::new(),
                            _ if game.game_over => {}
                            KeyCode::Char('w') | KeyCode::Up => game.camera.1 -= 1,
                            KeyCode::Char('s') | KeyCode::Down => game.camera.1 += 1,
                            KeyCode::Char('a') | KeyCode::Left => game.camera.0 -= 1,
                            KeyCode::Char('d') | KeyCode::Right => game.camera.0 += 1,
                            _ => {}
                        }
                    }
                }
                Event::Mouse(me) => {
                    let ix = me.column as i32 - game.board_inner.x as i32;
                    let iy = me.row as i32 - game.board_inner.y as i32;
                    let inside = ix >= 0
                        && iy >= 0
                        && ix < game.board_inner.width as i32
                        && iy < game.board_inner.height as i32;
                    let gx = game.camera.0 + ix;
                    let gy = game.camera.1 + iy;

                    if inside {
                        game.hover = Some((gx, gy));
                    } else {
                        game.hover = None;
                    }

                    if game.game_over {
                        continue;
                    }

                    match me.kind {
                        MouseEventKind::Down(MouseButton::Left) if inside => {
                            if game.revealed.contains(&(gx, gy)) && !game.is_mine(gx, gy) {
                                game.pressed = Some((gx, gy));
                            } else {
                                game.reveal(gx, gy);
                            }
                        }
                        MouseEventKind::Up(MouseButton::Left) => {
                            if let Some((px, py)) = game.pressed.take() {
                                if px == gx && py == gy {
                                    game.chord(px, py);
                                }
                            }
                        }
                        MouseEventKind::Down(MouseButton::Right) if inside => {
                            if game.revealed.contains(&(gx, gy)) && !game.is_mine(gx, gy) {
                                game.pressed = Some((gx, gy));
                            } else {
                                game.toggle_flag(gx, gy);
                            }
                        }
                        MouseEventKind::Up(MouseButton::Right) => {
                            if let Some((px, py)) = game.pressed.take() {
                                if px == gx && py == gy {
                                    game.chord(px, py);
                                }
                            }
                        }
                        MouseEventKind::Down(MouseButton::Middle) => {
                            game.dragging = Some((me.column, me.row));
                            game.pressed = None;
                        }
                        MouseEventKind::Up(MouseButton::Middle) => {
                            game.dragging = None;
                        }
                        MouseEventKind::Drag(MouseButton::Middle) => {
                            if let Some((sx, sy)) = game.dragging {
                                game.camera.0 += sx as i32 - me.column as i32;
                                game.camera.1 += sy as i32 - me.row as i32;
                                game.dragging = Some((me.column, me.row));
                            }
                        }
                        _ => {}
                    }
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }

        terminal.draw(|f| {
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
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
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
            f.render_widget(block.clone(), chunks[1]);

            let chord_cells: HashSet<(i32, i32)> = if let Some((px, py)) = game.pressed {
                if game.revealed.contains(&(px, py)) && !game.is_mine(px, py) {
                    let (_, _, closed) = game.chord_neighbors(px, py);
                    closed.into_iter().collect()
                } else {
                    HashSet::new()
                }
            } else {
                HashSet::new()
            };

            let chord_ok = if let Some((px, py)) = game.pressed {
                if game.revealed.contains(&(px, py)) && !game.is_mine(px, py) {
                    let (mines, flags, _) = game.chord_neighbors(px, py);
                    Some(flags >= mines)
                } else {
                    None
                }
            } else {
                None
            };

            let mut lines = Vec::new();
            for y in 0..inner.height {
                let mut spans = Vec::new();
                for x in 0..inner.width {
                    let gx = game.camera.0 + x as i32;
                    let gy = game.camera.1 + y as i32;
                    let is_hover = game.hover == Some((gx, gy));
                    let hint = if chord_cells.contains(&(gx, gy)) { chord_ok } else { None };
                    let (ch, style) = get_cell_display(game, gx, gy, is_hover, hint);
                    spans.push(Span::styled(ch.to_string(), style));
                }
                lines.push(Line::from(spans));
            }
            f.render_widget(Paragraph::new(Text::from(lines)), inner);

            if game.game_over {
                let w = 36;
                let h = 13;
                let cx = inner.x + inner.width.saturating_sub(w) / 2;
                let cy = inner.y + inner.height.saturating_sub(h) / 2;
                let popup_area = Rect::new(cx, cy, w, h);

                let bg_style = Style::default().bg(Color::Indexed(236));

                let border = Block::default()
                    .borders(Borders::ALL)
                    .title(" GAME OVER ")
                    .title_alignment(Alignment::Center)
                    .border_style(Style::default().fg(Color::Red));
                f.render_widget(border, popup_area);

                let bg_fill: Vec<Line> = (0..h)
                    .map(|_| Line::from(Span::styled(" ".repeat(w as usize), bg_style)))
                    .collect();
                f.render_widget(Paragraph::new(Text::from(bg_fill)), popup_area);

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
                        Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                    ),
                ]));
                popup_lines.push(Line::from(vec![
                    Span::styled("  рекорд:  ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{}", game.best),
                        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                    ),
                ]));
                popup_lines.push(Line::from(""));
                popup_lines.push(Line::from(Span::styled(
                    "  [r] рестарт   [q] выход",
                    Style::default().fg(Color::DarkGray),
                )));

                let popup_text = Paragraph::new(Text::from(popup_lines)).alignment(Alignment::Left);
                f.render_widget(popup_text, popup_area);
            }

            let help = Paragraph::new(" WASD/arrows: камера | ЛКМ: открыть/аккорд | ПКМ: флаг/аккорд | СКМ: drag | r: рестарт | q: выход ")
                .style(Style::default().fg(Color::DarkGray));
            f.render_widget(help, chunks[2]);
        })?;

        std::thread::sleep(Duration::from_millis(8));
    }
}

fn main() -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut game = Game::new();
    let result = run_app(&mut terminal, &mut game);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    result
}
