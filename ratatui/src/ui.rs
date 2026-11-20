use crate::{
    adb_shell_protocol::TerminalSize,
    app::{device_state, Action, App, FileAction, Modal, Tab},
    editor::Editor,
    files::Entry,
};
use ratatui::{
    layout::{Alignment, Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    Frame,
};
use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};
use tui_term::widget::{Cursor, PseudoTerminal};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const BG: Color = Color::Rgb(30, 30, 46);
const SIDE: Color = Color::Rgb(24, 24, 37);
const SURFACE: Color = Color::Rgb(49, 50, 68);
const HIGHLIGHT: Color = Color::Rgb(69, 71, 90);
const TEXT: Color = Color::Rgb(205, 214, 244);
const MUTED: Color = Color::Rgb(166, 173, 200);
const BLUE: Color = Color::Rgb(137, 180, 250);
const GREEN: Color = Color::Rgb(166, 227, 161);
const RED: Color = Color::Rgb(243, 139, 168);
const TEAL: Color = Color::Rgb(148, 226, 213);
const AMBER: Color = Color::Rgb(249, 226, 175);
const FOCUS: Color = Color::Rgb(49, 75, 83);
const TERMINAL_SELECTION: Color = Color::Rgb(88, 91, 112);
const TERMINAL_CURSOR: Color = Color::Rgb(245, 224, 220);
const TERMINAL_ANSI: [Color; 16] = [
    HIGHLIGHT,
    RED,
    GREEN,
    Color::Rgb(249, 226, 175),
    BLUE,
    Color::Rgb(245, 194, 231),
    Color::Rgb(148, 226, 213),
    Color::Rgb(186, 194, 222),
    TERMINAL_SELECTION,
    RED,
    GREEN,
    Color::Rgb(249, 226, 175),
    BLUE,
    Color::Rgb(245, 194, 231),
    Color::Rgb(148, 226, 213),
    MUTED,
];

#[derive(Clone, Copy)]
pub struct Geometry {
    area: Rect,
    top: Rect,
    side: Rect,
    tabs: Rect,
    body: Rect,
    footer: Rect,
    pub terminal: Rect,
}

pub fn geometry(area: Rect) -> Geometry {
    let [top, main, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    let width = (area.width / 4 + 3).clamp(19, 34).min(area.width / 2);
    let [side, right] =
        Layout::horizontal([Constraint::Length(width), Constraint::Min(0)]).areas(main);
    let [tabs, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(right);
    let terminal = Block::bordered().inner(body);
    Geometry {
        area,
        top,
        side,
        tabs,
        body,
        footer,
        terminal,
    }
}

impl Geometry {
    pub fn inside_modal(self, modal: &Modal, (x, y): (u16, u16)) -> bool {
        modal_area(self.area, modal).contains(Position::new(x, y))
    }

    pub fn size(self) -> TerminalSize {
        TerminalSize {
            rows: self.terminal.height.max(1),
            cols: self.terminal.width.max(2),
        }
    }

    fn side_inner(self) -> Rect {
        Block::bordered().inner(self.side)
    }

    pub fn control_rows(self) -> usize {
        self.side_inner().height as usize
    }

    pub fn control_at(self, app: &App, (x, y): (u16, u16)) -> Option<usize> {
        let inner = self.side_inner();
        if !inner.contains(Position::new(x, y)) {
            return None;
        }
        match sidebar_rows(&controls(app)).get(usize::from(y - inner.y) + app.control_scroll)? {
            SideRow::Control(index) => Some(*index),
            SideRow::Section(_) => None,
        }
    }

    pub fn inside_side(self, (x, y): (u16, u16)) -> bool {
        self.side.contains(Position::new(x, y))
    }

    pub fn inside_body(self, (x, y): (u16, u16)) -> bool {
        self.terminal.contains(Position::new(x, y))
    }

    pub fn cell_at(self, (x, y): (u16, u16)) -> Option<(u16, u16)> {
        self.inside_body((x, y))
            .then(|| (y - self.terminal.y, x - self.terminal.x))
    }

    pub fn file_rows(self) -> usize {
        self.terminal.height.saturating_sub(3).into()
    }

    pub fn file_at(self, position: (u16, u16), scroll: usize) -> Option<usize> {
        let (x, y) = position;
        let (_, list) = self.file_columns(self.terminal);
        if y < list.y.saturating_add(3) || !list.contains(Position::new(x, y)) {
            return None;
        }
        Some(usize::from(y - list.y - 3) + scroll)
    }

    fn file_columns(self, area: Rect) -> (Rect, Rect) {
        if self.terminal.width < 72 {
            return (Rect::ZERO, area);
        }
        let [tree, list] =
            Layout::horizontal([Constraint::Length(24), Constraint::Min(0)]).areas(area);
        (tree, list)
    }

    pub fn tree_at(self, (x, y): (u16, u16)) -> Option<(usize, usize)> {
        let (tree, _) = self.file_columns(self.terminal);
        if !tree.contains(Position::new(x, y)) || y < tree.y.saturating_add(3) {
            return None;
        }
        Some((usize::from(y - tree.y - 3), usize::from(x - tree.x)))
    }

    pub fn tree_indent(self, depth: usize) -> usize {
        let (tree, _) = self.file_columns(self.terminal);
        depth
            .saturating_mul(2)
            .min(usize::from(tree.width).saturating_sub(5))
    }

    pub fn help_at(self, (x, y): (u16, u16)) -> bool {
        help_area(self.top).contains(Position::new(x, y))
    }

    pub fn footer_at(self, (x, y): (u16, u16)) -> bool {
        self.footer.contains(Position::new(x, y))
    }
}

enum SideRow {
    Section(&'static str),
    Control(usize),
}

fn sidebar_rows(controls: &[(String, Action)]) -> Vec<SideRow> {
    let mut rows = Vec::with_capacity(controls.len() + 4);
    let mut current = "";
    for (index, (_, action)) in controls.iter().enumerate() {
        let section = match action {
            Action::Port
            | Action::Ports
            | Action::Baud
            | Action::DataBits
            | Action::Parity
            | Action::StopBits
            | Action::Serial
            | Action::SerialSync => "串口",
            Action::Device | Action::Devices | Action::Address | Action::Remote => "ADB 连接",
            Action::Codec | Action::Bitrate | Action::Scrcpy => "屏幕镜像",
            _ => "设备操作",
        };
        if section != current {
            current = section;
            rows.push(SideRow::Section(section));
        }
        rows.push(SideRow::Control(index));
    }
    rows
}

pub fn keep_sidebar_focus_visible(app: &mut App, geometry: Geometry) {
    let rows = sidebar_rows(&controls(app));
    if let Some(row) = rows
        .iter()
        .position(|row| matches!(row, SideRow::Control(index) if *index == app.control))
    {
        crate::app::keep_visible(&mut app.control_scroll, row, geometry.control_rows());
        let max = rows.len().saturating_sub(geometry.control_rows().max(1));
        app.control_scroll = app.control_scroll.min(max);
    }
}

pub fn controls(app: &App) -> Vec<(String, Action)> {
    let serial = &app.settings.serial;
    let selected = app.selected_device();
    let device = &app.settings.adb_device;
    let has_shell = app
        .shells
        .get(device)
        .is_some_and(|session| session.opening || session.connection.is_some());
    let serial_connected = app.serial.connection.is_some();
    let status = selected
        .map(|device| device_state(&device.state))
        .unwrap_or("未连接");
    let remote_connected = app
        .devices
        .iter()
        .any(|device| device.online() && device.id == app.settings.adb_address);
    let parity = match serial.parity.as_str() {
        "even" => "偶",
        "odd" => "奇",
        _ => "无",
    };
    let show = |value: &str| {
        if value.is_empty() {
            "—".into()
        } else {
            value.to_owned()
        }
    };
    vec![
        (
            format!("串口  {}  ▾", show(&serial.port_name)),
            Action::Port,
        ),
        (format!("波特率  {}  ▾", serial.baud_rate), Action::Baud),
        (format!("数据位  {}  ▾", serial.data_bits), Action::DataBits),
        (format!("校验位  {parity}  ▾"), Action::Parity),
        (format!("停止位  {}  ▾", serial.stop_bits), Action::StopBits),
        ("刷新串口".into(), Action::Ports),
        (
            if app.serial.opening {
                "取消打开串口"
            } else if serial_connected {
                "● 关闭串口"
            } else {
                "○ 打开串口"
            }
            .into(),
            Action::Serial,
        ),
        (
            format!(
                "自动尺寸同步  {}",
                if app.settings.serial_sync {
                    "开"
                } else {
                    "关"
                }
            ),
            Action::SerialSync,
        ),
        (format!("ADB  {}  ▾", show(device)), Action::Device),
        (format!("刷新 ADB  {status}"), Action::Devices),
        (
            format!("地址  {}", app.settings.adb_address),
            Action::Address,
        ),
        (
            if remote_connected {
                "断开远程 ADB"
            } else {
                "连接远程 ADB"
            }
            .into(),
            Action::Remote,
        ),
        (
            format!("视频编码  {}  ▾", app.settings.video_codec),
            Action::Codec,
        ),
        (
            format!("视频码率  {}", app.settings.video_bit_rate),
            Action::Bitrate,
        ),
        (
            if app.scrcpy.contains_key(device) {
                "● 关闭 scrcpy"
            } else {
                "○ 打开 scrcpy"
            }
            .into(),
            Action::Scrcpy,
        ),
        (
            if has_shell {
                "● 关闭 ADB Shell"
            } else {
                "○ 打开 ADB Shell"
            }
            .into(),
            Action::Shell,
        ),
        ("浏览设备文件".into(), Action::Files),
        ("ADB ROOT".into(), Action::Root),
        ("ADB REMOUNT".into(), Action::Remount),
        ("ADB SYNC".into(), Action::Sync),
    ]
}

fn label(app: &App, tab: &Tab) -> String {
    match tab {
        Tab::Serial => format!(
            " {} 串口终端 ",
            if app.serial.connection.is_some() {
                "●"
            } else {
                "○"
            }
        ),
        Tab::Shell(id) => format!(
            " {} Shell · {id} ",
            if app
                .shells
                .get(id)
                .is_some_and(|session| session.connection.is_some())
            {
                "●"
            } else {
                "○"
            }
        ),
        Tab::Files(id) => format!(" 文件 · {id} "),
    }
}

fn visible_tabs(app: &App, geometry: Geometry) -> Vec<(usize, String, u16, u16)> {
    let mut start = 0;
    let mut lengths = Vec::with_capacity(app.tabs.len());
    for tab in &app.tabs {
        let label = label(app, tab);
        let width = Line::raw(&label).width().min(u16::MAX.into()) as u16;
        lengths.push((label, width));
    }
    let mut width = 0;
    for (index, (_, len)) in lengths.iter().enumerate().take(app.active + 1) {
        width += u32::from(*len);
        while width > u32::from(geometry.tabs.width) && start < index {
            width -= u32::from(lengths[start].1);
            start += 1;
        }
    }
    let mut left = geometry.tabs.x;
    let mut visible = Vec::new();
    for (index, (label, len)) in lengths.into_iter().enumerate().skip(start) {
        let right = left.saturating_add(len).min(geometry.tabs.right());
        if left >= right {
            break;
        }
        visible.push((index, label, left, right));
        left = right;
    }
    visible
}

pub fn tab_at(app: &App, geometry: Geometry, (x, y): (u16, u16)) -> Option<usize> {
    if y != geometry.tabs.y {
        return None;
    }
    visible_tabs(app, geometry)
        .into_iter()
        .find_map(|(index, _, left, right)| (left <= x && x < right).then_some(index))
}

fn base() -> Style {
    Style::default().fg(TEXT).bg(BG)
}
fn faint() -> Style {
    Style::default().fg(MUTED)
}
fn accent() -> Style {
    Style::default().fg(TEAL).add_modifier(Modifier::BOLD)
}

fn panel(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(title)
        .title_style(if focused {
            Style::default().fg(TEXT)
        } else {
            faint()
        })
        .border_style(Style::default().fg(if focused { TEAL } else { HIGHLIGHT }))
}

fn clip(text: &str, width: usize) -> Cow<'_, str> {
    if text.width() <= width {
        return text.into();
    }
    if width == 0 {
        return "".into();
    }
    let mut result = String::new();
    let mut used = 1;
    for grapheme in text.graphemes(true) {
        used += grapheme.width();
        if used > width {
            break;
        }
        result.push_str(grapheme);
    }
    result.push('…');
    result.into()
}

fn path_label(path: &str, width: usize) -> Cow<'_, str> {
    if path.width() <= width {
        return path.into();
    }
    if width < 4 {
        return clip(path, width);
    }
    let mut start = path.len();
    let mut used = "…/".width();
    for (index, grapheme) in path.grapheme_indices(true).rev() {
        used += grapheme.width();
        if used > width {
            break;
        }
        start = index;
    }
    format!("…/{}", path[start..].trim_start_matches('/')).into()
}

fn address_label(address: &str, width: usize) -> Cow<'_, str> {
    if address.width() <= width || width <= 1 {
        return clip(address, width);
    }
    let mut start = address.len();
    let mut used = 1;
    for (index, grapheme) in address.grapheme_indices(true).rev() {
        used += grapheme.width();
        if used > width {
            break;
        }
        start = index;
    }
    format!("…{}", &address[start..]).into()
}

fn help_area(top: Rect) -> Rect {
    let width = if top.width >= 42 { 14 } else { 6 }.min(top.width);
    Rect::new(top.right() - width, top.y, width, top.height)
}

fn render_top(frame: &mut Frame<'_>, app: &App, g: Geometry) {
    let gtop = g.top;
    frame.render_widget(Block::default().style(base().bg(SURFACE)), gtop);
    let help = help_area(gtop);
    frame.render_widget(
        Paragraph::new(if help.width >= 14 {
            "Ctrl+F1 帮助 "
        } else {
            "帮助 "
        })
        .alignment(Alignment::Right)
        .style(accent().bg(SURFACE)),
        help,
    );
    let rest = Rect::new(gtop.x, gtop.y, help.x - gtop.x, gtop.height);
    let brand = " ▌ Serial Terminal ";
    frame.render_widget(
        Paragraph::new(clip(brand, usize::from(rest.width))).style(accent()),
        rest,
    );
    let online = app.devices.iter().filter(|device| device.online()).count();
    let device_meter = if online == 0 {
        "ADB 未连接".into()
    } else {
        format!("ADB {online} 在线")
    };
    let width = device_meter.width() as u16 + 3;
    if usize::from(rest.width) >= brand.width() + usize::from(width) + 2 {
        frame.render_widget(
            Paragraph::new(format!("{device_meter}  "))
                .style(Style::default().fg(if online > 0 { GREEN } else { MUTED }))
                .right_aligned(),
            Rect::new(rest.right() - width, rest.y, width, rest.height),
        );
    }
}

fn render_sidebar(frame: &mut Frame<'_>, app: &App, g: Geometry) {
    let style = base().bg(SIDE);
    let side = panel(" 功能区 ", app.sidebar).style(style);
    let inner = g.side_inner();
    frame.render_widget(side, g.side);
    let controls = controls(app);
    let rows = sidebar_rows(&controls);
    let width = usize::from(inner.width);
    for (index, row) in rows
        .iter()
        .skip(app.control_scroll)
        .take(usize::from(inner.height))
        .enumerate()
    {
        let area = Rect::new(inner.x, inner.y + index as u16, inner.width, 1);
        let line = match row {
            SideRow::Section(label) => {
                let titles = format!(" {label} ");
                Line::from(vec![
                    Span::styled(clip(&titles, width).into_owned(), accent()),
                    Span::styled(
                        "─".repeat(width.saturating_sub(titles.width())),
                        Style::default().fg(HIGHLIGHT),
                    ),
                ])
            }
            SideRow::Control(index) => {
                let (label, action) = &controls[*index];
                let focused = app.sidebar && *index == app.control;
                let prefix = if focused { "▸ " } else { "  " };
                let width = width.saturating_sub(prefix.width());
                let primary = matches!(
                    action,
                    Action::Serial
                        | Action::Scrcpy
                        | Action::Shell
                        | Action::Files
                        | Action::Remote
                );
                let mut segments = vec![Span::styled(prefix, accent())];
                if let Some((name, value)) = label
                    .split_once("  ")
                    .filter(|(name, value)| name.width() + 1 < width && !value.is_empty())
                {
                    let value_width = width - name.width() - 1;
                    let value = if value.width() > value_width {
                        value.trim_end_matches('▾').trim_end()
                    } else {
                        value
                    };
                    let value = if matches!(action, Action::Address) {
                        address_label(value, value_width)
                    } else {
                        clip(value, value_width)
                    }
                    .into_owned();
                    let padding = width.saturating_sub(name.width() + value.width());
                    segments.push(Span::raw(name.to_owned()));
                    segments.push(Span::styled(
                        format!("{}{value}", " ".repeat(padding)),
                        faint(),
                    ));
                } else {
                    segments.push(Span::styled(
                        clip(label, width).into_owned(),
                        if primary || focused {
                            accent()
                        } else {
                            Style::default().fg(TEXT)
                        },
                    ));
                }
                Line::from(segments).style(if focused { style.bg(FOCUS) } else { style })
            }
        };
        if matches!(row, SideRow::Control(i) if app.sidebar && *i == app.control) {
            frame.render_widget(Block::default().style(style.bg(FOCUS)), area);
        }
        frame.render_widget(Paragraph::new(line), area);
    }

    if rows.len() > usize::from(inner.height) && inner.height > 0 {
        let shown = usize::from(inner.height);
        let length = (shown * shown / rows.len()).max(1);
        let max = rows.len() - shown;
        let top = app.control_scroll.min(max) * (shown - length) / max;
        for y in top..top + length {
            let cell = &mut frame.buffer_mut()[(g.side.right() - 1, inner.y + y as u16)];
            cell.set_symbol("┃")
                .set_fg(if app.sidebar { TEAL } else { HIGHLIGHT });
        }
    }
}

fn render_footer(frame: &mut Frame<'_>, app: &App, g: Geometry) {
    let area = g.footer;
    frame.render_widget(Block::default().style(base().bg(SURFACE)), area);
    let hint = match (&app.modal, app.sidebar, app.active_tab()) {
        (Some(_), _, _) => "Esc 取消 ",
        (_, _, _) if app.error => "详情 ",
        (_, true, _) => "↑↓ 选择 · Enter 打开 ",
        (_, _, Tab::Files(_)) => "Enter 打开 · Ctrl+F2 功能区 ",
        _ => "Ctrl+F2 功能区 · Ctrl+F10 退出 ",
    };
    let reserved = if usize::from(area.width) >= hint.width() + 17 {
        hint.width() as u16
    } else {
        0
    };
    if reserved != 0 {
        frame.render_widget(
            Paragraph::new(hint).style(if app.error && app.modal.is_none() {
                accent()
            } else {
                faint()
            }),
            Rect::new(area.right() - reserved, area.y, reserved, area.height),
        );
    }
    let prefix = if app.error { " ! " } else { " " };
    let width = usize::from(area.width - reserved).saturating_sub(prefix.width() + 1);
    let status = clip(&app.status, width);
    let tone = if app.error { RED } else { MUTED };
    let line = Line::styled(format!("{prefix}{status}"), Style::default().fg(tone));
    frame.render_widget(
        Paragraph::new(line),
        Rect::new(area.x, area.y, area.width - reserved, area.height),
    );
}

pub fn render(frame: &mut Frame<'_>, app: &App) {
    let g = geometry(frame.area());
    frame.render_widget(Block::default().style(base()), g.area);
    render_top(frame, app, g);
    if g.area.width < 24 || g.area.height < 7 {
        frame.render_widget(Paragraph::new("请放大终端窗口").centered(), g.body);
        return;
    }

    render_sidebar(frame, app, g);

    frame.render_widget(Block::default().style(Style::default().bg(SIDE)), g.tabs);
    for (index, label, left, right) in visible_tabs(app, g) {
        let style = if index == app.active {
            accent().bg(FOCUS)
        } else {
            faint().bg(SIDE)
        };
        frame.render_widget(
            Paragraph::new(clip(&label, usize::from(right - left))).style(style),
            Rect::new(left, g.tabs.y, right - left, 1),
        );
    }

    match app.active_tab() {
        Tab::Files(device) => render_files(frame, app, g, device),
        _ => render_session(frame, app, g),
    }

    render_footer(frame, app, g);
    if let Some(modal) = &app.modal {
        for cell in &mut frame.buffer_mut().content {
            cell.modifier.insert(Modifier::DIM);
        }
        render_modal(frame, g.area, modal);
    }
}

fn render_session(frame: &mut Frame<'_>, app: &App, g: Geometry) {
    let Some(session) = app.session() else {
        return;
    };
    let title = if app.active_tab() == &Tab::Serial {
        let status = if session.opening {
            "连接中"
        } else if session.connection.is_some() {
            "已连接"
        } else {
            "未连接"
        };
        let stats = format!(
            " RX {} · TX {} ",
            format_bytes(session.rx),
            format_bytes(session.tx)
        );
        if stats.width() + status.width() + 3 <= usize::from(g.terminal.width) {
            format!(" {status} ·{stats}")
        } else {
            format!(" {status} ")
        }
    } else if session.connection.is_some() {
        " ADB Shell · 已连接 ".into()
    } else if session.opening {
        " ADB Shell · 正在连接 ".into()
    } else {
        " ADB Shell · 已退出 ".into()
    };
    frame.render_widget(panel(title, !app.sidebar), g.body);
    let show_cursor = !app.sidebar
        && app.modal.is_none()
        && session.connection.is_some()
        && session.screen().scrollback() == 0;
    let cursor = Cursor::default()
        .visibility(show_cursor)
        .symbol("▏")
        .style(base().fg(TERMINAL_CURSOR))
        .overlay_style(Style::reset().fg(BG).bg(TERMINAL_CURSOR));
    frame.render_widget(
        PseudoTerminal::new(session.screen()).cursor(cursor),
        g.terminal,
    );
    // tui-term maps VT defaults to Reset and the 16 ANSI colours to the host
    // palette. Resolve those cells to the app theme before flushing the frame.
    let buffer = frame.buffer_mut();
    for row in g.terminal.rows() {
        for position in row.positions() {
            let cell = &mut buffer[position];
            cell.fg = terminal_color(cell.fg, TEXT);
            cell.bg = terminal_color(cell.bg, BG);
        }
    }
    if let Some((start, end)) = session.selection {
        let (start, end) = if start > end {
            (end, start)
        } else {
            (start, end)
        };
        for row in start.0..=end.0.min(g.terminal.height.saturating_sub(1)) {
            let from = if row == start.0 { start.1 } else { 0 };
            let to = if row == end.0 {
                end.1
            } else {
                g.terminal.width.saturating_sub(1)
            };
            for col in from..=to.min(g.terminal.width.saturating_sub(1)) {
                if let Some(cell) = frame
                    .buffer_mut()
                    .cell_mut((g.terminal.x + col, g.terminal.y + row))
                {
                    cell.set_bg(TERMINAL_SELECTION);
                }
            }
        }
    }
    render_serial_empty(frame, app, g);
}

fn terminal_color(color: Color, default: Color) -> Color {
    match color {
        Color::Reset => default,
        Color::Indexed(index @ 0..=15) => TERMINAL_ANSI[usize::from(index)],
        color => color,
    }
}

fn serial_empty_action(app: &App, g: Geometry) -> Option<(Rect, String, Action)> {
    let terminal = g.terminal;
    if app.active_tab() != &Tab::Serial
        || app.serial.connection.is_some()
        || app.serial.opening
        || app.serial.rx != 0
        || terminal.height < 4
    {
        return None;
    }
    let port = &app.settings.serial.port_name;
    let (label, action) = if port.is_empty() {
        (" 刷新串口 ".to_owned(), Action::Ports)
    } else {
        (" 打开串口 ".to_owned(), Action::Serial)
    };
    let label = clip(&label, usize::from(terminal.width)).into_owned();
    let width = label.width() as u16;
    let button = Rect::new(
        terminal.x + (terminal.width - width) / 2,
        terminal.y + terminal.height / 2 + 1,
        width,
        1,
    );
    Some((button, label, action))
}

pub fn serial_action_at(app: &App, geometry: Geometry, (x, y): (u16, u16)) -> Option<Action> {
    let (area, _, action) = serial_empty_action(app, geometry)?;
    area.contains(Position::new(x, y)).then_some(action)
}

fn render_serial_empty(frame: &mut Frame<'_>, app: &App, g: Geometry) {
    let Some((button, label, _)) = serial_empty_action(app, g) else {
        return;
    };
    let area = Rect::new(g.terminal.x, button.y - 2, g.terminal.width, 1);
    let serial = &app.settings.serial;
    let status = if serial.port_name.is_empty() {
        "刷新后选择可用串口".into()
    } else {
        let parity = match serial.parity.as_str() {
            "even" => "E",
            "odd" => "O",
            _ => "N",
        };
        format!(
            "{} · {} baud · {}{parity}{}",
            serial.port_name, serial.baud_rate, serial.data_bits, serial.stop_bits
        )
    };
    frame.render_widget(
        Paragraph::new(clip(&status, usize::from(area.width)))
            .centered()
            .style(faint()),
        area,
    );
    frame.render_widget(
        Paragraph::new(label).centered().style(
            Style::default()
                .fg(SIDE)
                .bg(TEAL)
                .add_modifier(Modifier::BOLD),
        ),
        button,
    );
}

#[derive(Clone, Copy)]
pub enum ToolbarAction {
    Menu,
    Run(FileAction),
}

fn file_buttons(area: Rect) -> impl Iterator<Item = (Rect, &'static str, ToolbarAction)> {
    use FileAction::*;
    let mut x = area.x;
    [
        (" 操作 ▾ ", ToolbarAction::Menu),
        (" ← ", ToolbarAction::Run(Back)),
        (" → ", ToolbarAction::Run(Forward)),
        (" 刷新 ", ToolbarAction::Run(Refresh)),
        (" 上传 ", ToolbarAction::Run(Upload)),
        (" 下载 ", ToolbarAction::Run(Download)),
        (" 新建 ", ToolbarAction::Run(Mkdir)),
    ]
    .into_iter()
    .filter(move |(_, action)| {
        area.width >= 41 || !matches!(action, ToolbarAction::Run(Back | Forward))
    })
    .map_while(move |(label, action)| {
        let width = label.width() as u16;
        if x.saturating_add(width) > area.right() {
            return None;
        }
        let button = Rect::new(x, area.y, width, 1);
        x += width + 1;
        Some((button, label, action))
    })
}

pub fn file_action_at(g: Geometry, (x, y): (u16, u16)) -> Option<ToolbarAction> {
    file_buttons(g.terminal)
        .find_map(|(area, _, action)| area.contains(Position::new(x, y)).then_some(action))
}

fn render_files(frame: &mut Frame<'_>, app: &App, g: Geometry, device: &str) {
    let Some(browser) = app.files.get(device) else {
        return;
    };
    let online = app
        .devices
        .iter()
        .any(|item| item.id == device && item.online());
    let status = if !online {
        " · 离线"
    } else if browser.loading {
        " · 正在读取"
    } else if browser.busy {
        " · 处理中"
    } else if browser.list_failed {
        " · 读取失败"
    } else {
        ""
    };
    frame.render_widget(
        panel(format!(" 设备文件 · {device}{status} "), !app.sidebar),
        g.body,
    );
    let [actions, path, content] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(g.terminal);
    frame.render_widget(Block::default().style(base().bg(SURFACE)), actions);
    for (button, label, action) in file_buttons(actions) {
        let style = match action {
            ToolbarAction::Menu => accent().bg(FOCUS),
            ToolbarAction::Run(FileAction::Back) if browser.history_index == 0 => {
                faint().add_modifier(Modifier::DIM)
            }
            ToolbarAction::Run(FileAction::Forward)
                if browser.history_index + 1 >= browser.history.len() =>
            {
                faint().add_modifier(Modifier::DIM)
            }
            ToolbarAction::Run(_) => {
                if online && !browser.busy && !browser.loading {
                    Style::default().fg(TEXT)
                } else {
                    faint()
                }
            }
        };
        frame.render_widget(Paragraph::new(label).style(style), button);
    }
    let count = browser
        .entries
        .iter()
        .filter(|entry| entry.name != "..")
        .count();
    let summary = if browser.marked.is_empty() {
        format!("{count} 项 ")
    } else {
        format!("选中 {} 项 ", browser.marked.len())
    };
    let reserve = if usize::from(path.width) >= summary.width() + 12 {
        summary.width() as u16 + 1
    } else {
        0
    };
    if reserve > 0 {
        frame.render_widget(
            Paragraph::new(summary).style(faint()).right_aligned(),
            Rect::new(path.right() - reserve, path.y, reserve, 1),
        );
    }
    frame.render_widget(
        Paragraph::new(format!(
            " {}",
            path_label(
                &browser.path,
                usize::from(path.width - reserve).saturating_sub(1)
            )
        ))
        .style(Style::default().fg(TEXT)),
        Rect::new(path.x, path.y, path.width - reserve, 1),
    );
    let (tree, files) = g.file_columns(content);
    if tree.width > 0 {
        let mut tree_lines = vec![Line::styled(" 目录树", faint().bg(SIDE))];
        tree_lines.extend(
            browser
                .tree()
                .into_iter()
                .skip(browser.tree_scroll)
                .take(g.file_rows())
                .map(|(depth, directory, name)| {
                    let marker = if browser.expanded.contains(directory) {
                        '▾'
                    } else {
                        '▸'
                    };
                    let style = if directory == browser.path {
                        accent().bg(HIGHLIGHT)
                    } else {
                        faint()
                    };
                    let indent = g.tree_indent(depth);
                    let label = format!("{}{marker} {name}", " ".repeat(indent));
                    Line::styled(
                        clip(&label, usize::from(tree.width.saturating_sub(2))).into_owned(),
                        style,
                    )
                }),
        );
        frame.render_widget(
            Paragraph::new(tree_lines).block(
                Block::default()
                    .borders(Borders::RIGHT)
                    .border_style(Style::default().fg(HIGHLIGHT)),
            ),
            tree,
        );
    }
    let [header, list] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(files);
    file_row(
        frame,
        header,
        "  名称",
        "大小",
        "修改于",
        "权限",
        faint().bg(SIDE),
    );
    for (row, entry) in browser
        .entries
        .iter()
        .enumerate()
        .skip(browser.scroll)
        .take(usize::from(list.height))
    {
        let area = Rect::new(
            list.x,
            list.y + (row - browser.scroll) as u16,
            list.width,
            1,
        );
        let checked = browser.marked.contains(&entry.path);
        let style = if !online {
            faint()
        } else if row == browser.cursor {
            Style::default().fg(TEXT).bg(FOCUS)
        } else if checked {
            Style::default().fg(TEAL).bg(SURFACE)
        } else if entry.directory {
            Style::default().fg(BLUE)
        } else {
            base()
        };
        let marker = if checked { "◆" } else { " " };
        let kind = if entry.directory { "▸" } else { " " };
        let name = format!("{marker}{kind} {}", entry.name);
        file_row(
            frame,
            area,
            &name,
            &file_size(entry),
            &modified(entry.modified),
            &entry.mode,
            style,
        );
    }
    if browser.entries.is_empty() && list.height > 0 {
        let message = if !online {
            "设备离线"
        } else if browser.loading {
            "正在读取目录…"
        } else if browser.list_failed {
            "读取失败 · R 重试"
        } else {
            "目录为空 · N 新建"
        };
        let row = Rect::new(list.x, list.y + list.height / 2, list.width, 1);
        frame.render_widget(
            Paragraph::new(clip(message, usize::from(list.width)))
                .centered()
                .style(faint()),
            row,
        );
    }
}

fn file_row(
    frame: &mut Frame<'_>,
    area: Rect,
    name: &str,
    size: &str,
    time: &str,
    mode: &str,
    style: Style,
) {
    frame.render_widget(Block::default().style(style), area);
    let size_width = if area.width >= 31 { 10 } else { 0 };
    let time_width = if area.width >= 49 { 13 } else { 0 };
    let mode_width = if area.width >= 60 { 7 } else { 0 };
    let [name_area, size_area, time_area, mode_area] = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(size_width),
        Constraint::Length(time_width),
        Constraint::Length(mode_width),
    ])
    .areas(area);
    frame.render_widget(
        Paragraph::new(filename_label(
            name,
            usize::from(name_area.width).saturating_sub(1),
        ))
        .style(style),
        name_area,
    );
    frame.render_widget(Paragraph::new(size).style(style), size_area);
    frame.render_widget(Paragraph::new(time).style(style), time_area);
    frame.render_widget(Paragraph::new(mode).style(style), mode_area);
}

fn filename_label(name: &str, width: usize) -> Cow<'_, str> {
    if name.width() <= width {
        return name.into();
    }
    if let Some((stem, extension)) = name.rsplit_once('.') {
        let extension = extension.width();
        if extension > 0 && extension <= 8 && width >= extension + 7 {
            let suffix = &name[stem.len()..];
            return format!("{}{suffix}", clip(stem, width - extension - 1)).into();
        }
    }
    clip(name, width)
}

fn file_size(entry: &Entry) -> String {
    if entry.directory {
        return "—".into();
    }
    format_bytes(entry.size)
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    for unit in ["KiB", "MiB", "GiB"] {
        size /= 1024.0;
        if size < 1024.0 || unit == "GiB" {
            return format!("{size:.1} {unit}");
        }
    }
    String::new()
}

fn modified(timestamp: i64) -> String {
    if timestamp <= 0 {
        return String::new();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let elapsed = now.saturating_sub(timestamp as u64);
    match elapsed {
        0..60 => "刚刚".into(),
        60..3600 => format!("{} 分钟前", elapsed / 60),
        3600..86400 => format!("{} 小时前", elapsed / 3600),
        _ => format!("{} 天前", elapsed / 86400),
    }
}

fn modal_area(area: Rect, modal: &Modal) -> Rect {
    let desired_height = match modal {
        Modal::Pick { options, .. } => options.len().min(16) as u16 + 3,
        Modal::Edit { .. } => 5,
        Modal::Upload(_) => 6,
        Modal::Help => 13,
        Modal::Notice(_) => 12,
    };
    let width = area.width.saturating_sub(4).min(72);
    let height = area.height.saturating_sub(2).min(desired_height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

pub fn modal_option_at(geometry: Geometry, modal: &Modal, (x, y): (u16, u16)) -> Option<usize> {
    let Modal::Pick { options, index, .. } = modal else {
        return None;
    };
    let area = Block::bordered().inner(modal_area(geometry.area, modal));
    if !area.contains(Position::new(x, y)) {
        return None;
    }
    let rows = usize::from(area.height.saturating_sub(1).max(1));
    let start = index.saturating_sub(rows - 1);
    let item = start + usize::from(y - area.y);
    (item < options.len() && usize::from(y - area.y) < rows).then_some(item)
}

fn render_modal(frame: &mut Frame<'_>, area: Rect, modal: &Modal) {
    let area = modal_area(area, modal);
    let title = match modal {
        Modal::Pick { title, .. } | Modal::Edit { title, .. } => title.clone(),
        Modal::Upload(upload) => format!("上传重命名 {}/{}", upload.index + 1, upload.files.len()),
        Modal::Help => "操作说明".into(),
        Modal::Notice(_) => "操作详情".into(),
    };
    frame.render_widget(Clear, area);
    let block = panel(format!(" {title} "), true).style(Style::default().bg(SURFACE));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    match modal {
        Modal::Pick { options, index, .. } => {
            let rows = usize::from(inner.height.saturating_sub(1).max(1));
            let start = index.saturating_sub(rows - 1);
            let mut lines = options
                .iter()
                .enumerate()
                .skip(start)
                .take(rows)
                .map(|(item, (label, _))| {
                    Line::styled(
                        format!(" {} {label}", if index == &item { "›" } else { " " }),
                        if index == &item {
                            accent().bg(HIGHLIGHT)
                        } else {
                            base().bg(SURFACE)
                        },
                    )
                })
                .collect::<Vec<_>>();
            if options.is_empty() {
                lines.push(Line::styled("  当前无可选项目", faint()));
            }
            lines.push(Line::styled(" ↑↓ 选择  Enter 确认  Esc 取消", faint()));
            frame.render_widget(Paragraph::new(lines), inner);
        }
        Modal::Edit { editor, error, .. } => {
            render_edit(frame, inner, editor, "", error.as_deref())
        }
        Modal::Upload(upload) => {
            let (path, _) = &upload.files[upload.index];
            render_edit(
                frame,
                inner,
                &upload.editor,
                &path.display().to_string(),
                None,
            );
        }
        Modal::Help => {
            let lines = Text::from(vec![
                Line::raw(" Ctrl+F2 / Ctrl+F3    功能区 / 当前内容"),
                Line::raw(" Ctrl+F4 / Ctrl+F5    上一个 / 下一个标签"),
                Line::raw(" Ctrl+F6 / Ctrl+F10   关闭标签 / 退出"),
                Line::raw(" 终端  拖选、右键、滚轮、Shift+PageUp/Down"),
                Line::raw(" 文件  Enter 打开、退格返回、Alt+←/→ 历史"),
                Line::raw(" 文件  空格或 Ctrl+单击多选、右键打开操作"),
                Line::raw(" 文件  Ctrl+C / Ctrl+V  复制 / 粘贴文件"),
                Line::styled(" Esc 关闭帮助", faint()),
            ]);
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Modal::Notice(message) => {
            frame.render_widget(
                Paragraph::new(message.as_str())
                    .style(Style::default().fg(AMBER))
                    .wrap(Wrap { trim: true }),
                inner,
            );
        }
    }
}

fn render_edit(
    frame: &mut Frame<'_>,
    area: Rect,
    editor: &Editor,
    note: &str,
    error: Option<&str>,
) {
    if area.width < 3 || area.height == 0 {
        return;
    }
    let show_note = !note.is_empty() && area.height >= 3;
    let y = area.y + u16::from(show_note);
    if show_note {
        frame.render_widget(
            Paragraph::new(path_label(note, usize::from(area.width))).style(faint()),
            Rect::new(area.x, area.y, area.width, 1),
        );
    }
    let width = usize::from(area.width - 2);
    let (before, after) = editor.parts();
    let mut start = 0;
    if before.width() >= width {
        let mut used = 2;
        start = before.len();
        for (index, cell) in before.grapheme_indices(true).rev() {
            used += cell.width();
            if used > width {
                break;
            }
            start = index;
        }
    }
    let left_edge = if start == 0 { "" } else { "…" };
    let cursor = left_edge.width() + before[start..].width();
    let right = clip(after, width.saturating_sub(cursor));
    let value_style = if editor.selected {
        Style::default().bg(TEAL).fg(SIDE)
    } else {
        Style::default().fg(TEXT)
    };
    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(
            format!("{left_edge}{}{right}", &before[start..]),
            value_style,
        ),
    ]);
    let field = Rect::new(area.x, y, area.width, 1);
    frame.render_widget(Block::default().style(base().bg(SIDE)), field);
    frame.render_widget(Paragraph::new(line), field);
    if !editor.selected {
        frame.set_cursor_position((area.x + 1 + cursor as u16, y));
    }
    if let Some(error) = error.filter(|_| y + 2 < area.bottom()) {
        let width = usize::from(area.width).saturating_sub(1);
        frame.render_widget(
            Paragraph::new(format!(" {}", clip(error, width))).style(Style::default().fg(RED)),
            Rect::new(area.x, y + 1, area.width, 1),
        );
    }
    if y + 1 < area.bottom() {
        let help = if area.width >= 45 {
            " Enter 确认  Ctrl+A 全选  Esc 取消"
        } else {
            " Enter 确认  Esc 取消"
        };
        frame.render_widget(
            Paragraph::new(clip(help, usize::from(area.width))).style(faint()),
            Rect::new(area.x, area.bottom() - 1, area.width, 1),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Session;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn compact_workspace_keeps_primary_file_actions_and_extensions() {
        let geometry = geometry(Rect::new(0, 0, 53, 18));
        let buttons = file_buttons(geometry.terminal).collect::<Vec<_>>();
        assert!(buttons
            .iter()
            .any(|(_, _, action)| matches!(action, ToolbarAction::Run(FileAction::Download))));
        assert!(buttons
            .iter()
            .any(|(_, _, action)| matches!(action, ToolbarAction::Run(FileAction::Upload))));
        for (bounds, _, _) in buttons {
            assert!(bounds.right() <= geometry.terminal.right());
            assert!(file_action_at(geometry, (bounds.x, bounds.y)).is_some());
            assert!(file_action_at(geometry, (bounds.x, bounds.y + 1)).is_none());
        }
        let filename = filename_label("串口回显屏幕截图和补全结果.log", 18);
        assert!(filename.ends_with("….log"));
        assert!(filename.width() <= 18);
    }

    #[test]
    fn section_labels_do_not_act_like_controls_and_scrolled_focus_stays_visible() {
        let mut app = App::new();
        let geometry = geometry(Rect::new(0, 0, 53, 18));
        let inner = geometry.side_inner();
        assert_eq!(geometry.control_at(&app, (inner.x, inner.y)), None);
        assert_eq!(geometry.control_at(&app, (inner.x, inner.y + 1)), Some(0));
        app.control = controls(&app).len() - 1;
        keep_sidebar_focus_visible(&mut app, geometry);
        assert!((inner.y..inner.bottom())
            .any(|y| geometry.control_at(&app, (inner.x, y)) == Some(app.control)));
    }

    #[test]
    fn terminal_renders_theme_defaults_and_ansi_without_losing_extended_colors() {
        let mut app = App::new();
        let size = Rect::new(0, 0, 100, 28);
        let geometry = geometry(size);
        app.serial = Session::new(0, geometry.size());
        app.serial
            .output(b"D\x1b[31;44mA\x1b[38;5;123;48;2;10;20;30mB\x1b[0mC");
        app.serial.selection = Some(((0, 3), (0, 3)));
        let mut display = Terminal::new(TestBackend::new(size.width, size.height)).unwrap();
        display.draw(|frame| render(frame, &app)).unwrap();
        let buffer = display.backend().buffer();
        let terminal = geometry.terminal;
        let cell = |index| &buffer[(terminal.x + index, terminal.y)];
        assert_eq!((cell(0).fg, cell(0).bg), (TEXT, BG));
        assert_eq!((cell(1).fg, cell(1).bg), (RED, BLUE));
        assert_eq!(
            (cell(2).fg, cell(2).bg),
            (Color::Indexed(123), Color::Rgb(10, 20, 30))
        );
        assert_eq!((cell(3).fg, cell(3).bg), (TEXT, TERMINAL_SELECTION));
        assert_eq!((cell(4).fg, cell(4).bg), (TEXT, BG));
    }
}
