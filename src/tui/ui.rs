//! Render de la TUI con ratatui.

use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap},
};

use crate::{
    engine::Desired,
    tui::app::{App, Modal, preset_rgb},
};

pub const FOOTER: &str = "j/k mover · espacio on/off · ←/→ brillo · c color · t temp · s escenas · 1-9 presets · g alcance · a todas · d descubrir · r renombrar · / filtrar · h ocultar · f flash · l log · Tab foco · ? ayuda · q salir";

pub fn render(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if area.width < 64 || area.height < 18 {
        let text = Text::from(vec![
            Line::from("terminal muy chica"),
            Line::from("q salir · ? ayuda · / filtrar"),
        ]);
        frame.render_widget(
            Paragraph::new(text)
                .alignment(Alignment::Center)
                .block(Block::default().borders(Borders::ALL).title("openwiz")),
            area,
        );
        return;
    }

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(2),
    ])
    .split(area);

    let header = format!(
        "openwiz · Alcance: {} · teclado: {}",
        app.target_label(),
        if app.keyboard_ok { "OK" } else { "—" }
    );
    frame.render_widget(
        Paragraph::new(header).style(Style::default().fg(Color::Cyan)),
        rows[0],
    );

    let list_width = (area.width * 34 / 100)
        .max(26)
        .min(area.width.saturating_sub(20));
    let columns =
        Layout::horizontal([Constraint::Length(list_width), Constraint::Min(20)]).split(rows[1]);
    render_list(frame, app, columns[0]);
    render_detail(frame, app, columns[1]);

    let footer = match &app.toast {
        Some(toast) => format!("{FOOTER} · {toast}"),
        None => FOOTER.to_string(),
    };
    frame.render_widget(
        Paragraph::new(footer)
            .style(Style::default().fg(Color::DarkGray))
            .wrap(Wrap { trim: false }),
        rows[2],
    );

    if app.help {
        render_help(frame, area);
    }
    if app.logs_visible {
        render_logs(frame, app, area);
    }
    render_modal(frame, app, area);
}

fn render_modal(frame: &mut Frame, app: &App, area: Rect) {
    match &app.modal {
        Modal::None => {}
        Modal::Color(editor) => {
            let popup = centered(area, 62, 15);
            frame.render_widget(Clear, popup);
            let channel = editor.channel;
            let line = |label: &str, value: String, active: bool| {
                let style = if active {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                Line::from(vec![
                    Span::styled(format!("{label:>2} "), style),
                    Span::raw(value),
                ])
            };
            let rgb = editor.rgb();
            let mut lines = vec![
                Line::from("Color HSV"),
                line(
                    "H",
                    format!("{:>3}°", editor.h),
                    channel == crate::tui::app::ColorChannel::H,
                ),
                line(
                    "S",
                    format!("{:>3}%", editor.s),
                    channel == crate::tui::app::ColorChannel::S,
                ),
                line(
                    "V",
                    format!("{:>3}%", editor.v),
                    channel == crate::tui::app::ColorChannel::V,
                ),
                Line::from(""),
                Line::from(vec![
                    Span::styled("██ ", Style::default().fg(terminal_color(rgb))),
                    Span::raw(crate::tui::app::rgb_hex(rgb)),
                ]),
            ];
            if let Some(warning) = &editor.warning {
                lines.push(Line::from(Span::styled(
                    warning.clone(),
                    Style::default().fg(Color::Yellow),
                )));
            }
            lines.push(Line::from(
                "j/k canal · h/l ±1 · Shift ±10 · r reset · Enter aplicar · Esc cancelar",
            ));
            frame.render_widget(
                Paragraph::new(lines).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("Editor de color"),
                ),
                popup,
            );
        }
        Modal::Scenes(modal) => {
            let popup = centered(area, 92.min(area.width), 13);
            frame.render_widget(Clear, popup);
            let mut lines = Vec::new();
            for row in 0..4 {
                let mut spans = Vec::new();
                for column in 0..8 {
                    let index = row * 8 + column;
                    let (id, name) = crate::scenes::SCENES[index];
                    let label = format!("{id:>2} {:<11.11}", name);
                    let style = if index == modal.index {
                        Style::default().fg(Color::Black).bg(Color::Cyan)
                    } else {
                        Style::default()
                    };
                    spans.push(Span::styled(format!("{label} "), style));
                }
                lines.push(Line::from(spans));
            }
            let (id, name) = crate::scenes::SCENES[modal.index];
            lines.push(Line::from(""));
            lines.push(Line::from(format!("Escena {id} · {name}")));
            lines.push(Line::from("h/j/k/l mover · Enter aplicar · Esc cerrar"));
            frame.render_widget(
                Paragraph::new(lines)
                    .block(Block::default().borders(Borders::ALL).title("Escenas")),
                popup,
            );
        }
        Modal::Rename(state) => {
            let popup = centered(area, 64, 9);
            frame.render_widget(Clear, popup);
            let mut lines = vec![
                Line::from(format!("id: {} (no cambia)", state.id)),
                Line::from(format!("nombre: {}", state.input)),
            ];
            if let Some(error) = &state.error {
                lines.push(Line::from(Span::styled(
                    error.clone(),
                    Style::default().fg(Color::Red),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from("Enter guardar · Esc cancelar"));
            frame.render_widget(
                Paragraph::new(lines)
                    .block(Block::default().borders(Borders::ALL).title("Renombrar")),
                popup,
            );
        }
        Modal::Discover(state) => {
            let popup = centered(area, 84.min(area.width), 18);
            frame.render_widget(Clear, popup);
            let mut lines = Vec::new();
            if state.loading {
                lines.push(Line::from("Descubriendo… 800 ms"));
            } else if let Some(error) = &state.error {
                lines.push(Line::from(Span::styled(
                    error.clone(),
                    Style::default().fg(Color::Red),
                )));
            } else {
                let mut last_known = false;
                for (index, entry) in state.entries.iter().enumerate() {
                    if !last_known && entry.known {
                        lines.push(Line::from("— Conocidas —"));
                        last_known = true;
                    }
                    if index == 0 && !entry.known {
                        lines.push(Line::from("— Nuevas —"));
                    }
                    let marker = if entry.added { "✓" } else { " " };
                    let prefix = if index == state.selected { "▶" } else { " " };
                    lines.push(Line::from(format!(
                        "{prefix} [{marker}] {:<12} {:<15} {}",
                        entry.mac,
                        entry.ip,
                        entry.model.clone().unwrap_or_default()
                    )));
                }
                if state.entries.is_empty() {
                    lines.push(Line::from("No se encontraron luces."));
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::from(
                "j/k mover · a agregar · A agregar nuevas · Enter cerrar · Esc cancelar",
            ));
            frame.render_widget(
                Paragraph::new(lines)
                    .block(Block::default().borders(Borders::ALL).title("Descubrir")),
                popup,
            );
        }
    }
}

fn terminal_color((r, g, b): (u8, u8, u8)) -> Color {
    let truecolor = std::env::var("COLORTERM")
        .map(|value| value.contains("truecolor") || value.contains("24bit"))
        .unwrap_or(false);
    if truecolor {
        Color::Rgb(r, g, b)
    } else {
        Color::Indexed(rgb_to_ansi256(r, g, b))
    }
}

fn rgb_to_ansi256(r: u8, g: u8, b: u8) -> u8 {
    if r == g && g == b {
        if r < 8 {
            16
        } else if r > 248 {
            231
        } else {
            (232 + ((u16::from(r) - 8) * 24 / 247)) as u8
        }
    } else {
        16 + 36 * (u16::from(r) * 5 / 255) as u8
            + 6 * (u16::from(g) * 5 / 255) as u8
            + (u16::from(b) * 5 / 255) as u8
    }
}

fn render_list(frame: &mut Frame, app: &App, area: Rect) {
    let visible = app.visible_indices();
    let items: Vec<ListItem> = visible
        .iter()
        .map(|index| {
            let light = &app.lights[*index];
            let meta = app.meta_for(&light.mac);
            let symbol = if light.pending {
                "◌"
            } else if !light.online {
                "✕"
            } else if app.is_on(&light.mac) {
                "●"
            } else {
                "○"
            };
            let mut place = meta.room.clone();
            if let Some(group) = &meta.group {
                if !place.is_empty() {
                    place.push_str(" / ");
                }
                place.push_str(group);
            }
            let ip = meta.ip.clone().unwrap_or_else(|| "sin IP".to_string());
            let rssi = match light.rssi {
                Some(rssi) => format!("{} {} dBm", rssi_bars(rssi), rssi),
                None => "—".to_string(),
            };
            let lines = vec![
                Line::from(vec![
                    Span::styled(symbol, Style::default().fg(state_color(app, &light.mac))),
                    Span::raw(" "),
                    Span::styled(
                        light.name.clone(),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(format!("  {place} · {ip}")),
                Line::from(format!("  {rssi}")),
            ];
            ListItem::new(Text::from(lines))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!("Luces ({})", visible.len())),
        )
        .highlight_symbol("▶ ")
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );

    let mut state = ListState::default();
    state.select(
        visible
            .iter()
            .position(|index| *index == app.selected)
            .or(Some(0)),
    );
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_detail(frame: &mut Frame, app: &App, area: Rect) {
    let Some(light) = app.selected_state() else {
        frame.render_widget(
            Paragraph::new("No hay luces")
                .alignment(Alignment::Center)
                .block(Block::default().borders(Borders::ALL).title("Detalle")),
            area,
        );
        return;
    };
    let meta = app.meta_for(&light.mac);
    let block = Block::default().borders(Borders::ALL).title("Detalle");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::vertical([
        Constraint::Length(4),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(3),
    ])
    .split(inner);

    let mut identity = vec![
        Line::from(Span::styled(
            light.name.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("id: {}", light.mac)),
        Line::from(format!(
            "room: {} · grupo: {}",
            if meta.room.is_empty() {
                "—"
            } else {
                &meta.room
            },
            meta.group.as_deref().unwrap_or("—")
        )),
    ];
    if let Some(error) = &light.last_error {
        identity.push(Line::from(Span::styled(
            error.clone(),
            Style::default().fg(Color::Red),
        )));
    }
    frame.render_widget(Paragraph::new(identity), sections[0]);

    let dimming = app.current_dimming(&light.mac);
    let brightness = Gauge::default()
        .block(Block::default().borders(Borders::ALL).title("Brillo"))
        .gauge_style(Style::default().fg(Color::Yellow))
        .ratio(f64::from(dimming) / 100.0)
        .label(format!("{dimming}%"));
    frame.render_widget(brightness, sections[1]);

    frame.render_widget(
        Paragraph::new(color_line(light))
            .block(Block::default().borders(Borders::ALL).title("Color")),
        sections[2],
    );

    match app.display_temp(&light.mac) {
        Some(temp) => {
            let ratio = ((f64::from(temp) - 2200.0) / (6500.0 - 2200.0)).clamp(0.0, 1.0);
            let temp_gauge = Gauge::default()
                .block(Block::default().borders(Borders::ALL).title("Temp"))
                .gauge_style(Style::default().fg(Color::Blue))
                .ratio(ratio)
                .label(format!("{temp} K"));
            frame.render_widget(temp_gauge, sections[3]);
        }
        None => {
            let line = Line::from(vec![
                Span::styled("—", Style::default().add_modifier(Modifier::BOLD)),
                Span::raw("  "),
                Span::styled("modo color", Style::default().fg(Color::DarkGray)),
            ]);
            frame.render_widget(
                Paragraph::new(line).block(Block::default().borders(Borders::ALL).title("Temp")),
                sections[3],
            );
        }
    }

    let scene = match light
        .confirmed
        .as_ref()
        .and_then(|pilot| pilot.scene_id)
        .filter(|scene| *scene > 0)
    {
        Some(scene) => format!("Escena {} · {}", crate::cli::scene_name(scene), scene),
        None => "Escena —".to_string(),
    };
    frame.render_widget(
        Paragraph::new(scene).block(Block::default().borders(Borders::ALL).title("Escena")),
        sections[4],
    );

    let mut presets = vec![Line::from("1..9")];
    let mut spans = Vec::new();
    for number in 1..=9 {
        if let Some((r, g, b)) = preset_rgb(number) {
            spans.push(Span::styled(
                format!(" {number} "),
                Style::default().fg(Color::Rgb(r, g, b)),
            ));
        }
    }
    presets.push(Line::from(spans));
    frame.render_widget(
        Paragraph::new(presets)
            .block(Block::default().borders(Borders::ALL).title("Presets"))
            .wrap(Wrap { trim: true }),
        sections[5],
    );
}

fn state_color(app: &App, mac: &str) -> Color {
    if app
        .lights
        .iter()
        .find(|light| light.mac == mac)
        .is_some_and(|light| light.pending)
    {
        Color::Yellow
    } else if app.is_on(mac) {
        Color::Green
    } else {
        Color::DarkGray
    }
}

fn color_line(light: &crate::engine::LightState) -> Line<'static> {
    let confirmed = light.confirmed.as_ref();
    if let Some((r, g, b)) = confirmed.and_then(|pilot| pilot.rgb()) {
        return Line::from(vec![
            Span::styled("██", Style::default().fg(Color::Rgb(r, g, b))),
            Span::raw(format!(" #{r:02x}{g:02x}{b:02x}")),
        ]);
    }
    if let Some(temp) = confirmed.and_then(|pilot| pilot.temp) {
        return Line::from(format!("{temp} K"));
    }
    if let Some(scene) = confirmed
        .and_then(|pilot| pilot.scene_id)
        .filter(|scene| *scene > 0)
    {
        return Line::from(format!("escena {scene}"));
    }
    if matches!(light.desired, Some(Desired::Color(_, _, _))) {
        return Line::from("color pendiente");
    }
    Line::from("—")
}

fn rssi_bars(rssi: i32) -> &'static str {
    if rssi >= -55 {
        "▂▄▆"
    } else if rssi >= -65 {
        "▂▄"
    } else if rssi >= -75 {
        "▂"
    } else {
        "▁"
    }
}

fn render_help(frame: &mut Frame, area: Rect) {
    let popup = centered(area, 78, 22);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from("Global: q salir · ? cerrar · Tab foco · g alcance · a todas"),
        Line::from("Lista: j/k ↑/↓ mover · Home/End · / filtrar · h ocultar"),
        Line::from("Control: espacio on/off · ←/→ brillo · 1-9 presets"),
        Line::from("Color: c editor · f flash"),
        Line::from("Temp: t entrar · ←/→ ±100K · Shift ±500K · Esc salir"),
        Line::from("Escenas: s selector"),
        Line::from(""),
        Line::from("Otras: d descubrir · r renombrar · l log"),
        Line::from("? o Esc cierra esta ayuda"),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title("Ayuda"))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn render_logs(frame: &mut Frame, app: &App, area: Rect) {
    let height = (area.height / 3).max(6);
    let popup = Rect::new(area.x, area.y + area.height - height, area.width, height);
    frame.render_widget(Clear, popup);
    let lines: Vec<Line> = app
        .log
        .iter()
        .rev()
        .take(usize::from(height.saturating_sub(2)))
        .rev()
        .map(|line| Line::from(line.clone()))
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title("Log"))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::{Desired, LightState},
        tui::app::{App, LightMeta},
    };
    use ratatui::{Terminal, backend::TestBackend};
    use std::collections::HashMap;

    fn state(mac: &str, name: &str, on: bool) -> LightState {
        LightState {
            mac: mac.to_string(),
            name: name.to_string(),
            desired: None,
            confirmed: Some(crate::proto::Pilot {
                mac: mac.to_string(),
                state: on,
                dimming: Some(70),
                temp: Some(2700),
                rssi: -57,
                ..Default::default()
            }),
            pending: false,
            online: true,
            last_error: None,
            rssi: Some(-57),
        }
    }

    fn app() -> App {
        let lights = vec![
            state("a8bb50fa61f0", "Foco escritorio", true),
            state("a8bb50fa61f1", "Luz sala", false),
        ];
        let mut meta = HashMap::new();
        meta.insert("a8bb50fa61f0".to_string(), LightMeta::default());
        meta.insert("a8bb50fa61f1".to_string(), LightMeta::default());
        App::new(lights, meta)
    }

    fn render_text(app: &App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        buffer
            .content()
            .chunks(usize::from(width))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_header_list_detail_and_footer() {
        let text = render_text(&app(), 100, 30);
        assert!(text.contains("openwiz"), "{text}");
        assert!(text.contains("Foco escritorio"), "{text}");
        assert!(text.contains("Luz sala"), "{text}");
        assert!(text.contains("j/k mover"), "{text}");
        assert!(text.contains("Detalle"), "{text}");
    }

    #[test]
    fn renders_small_terminal_message() {
        let text = render_text(&app(), 40, 10);
        assert!(text.contains("terminal muy chica"), "{text}");
    }
    #[test]
    fn temp_section_shows_confirmed_kelvin() {
        let text = render_text(&app(), 100, 30);
        assert!(section_row(&text, "Temp").contains("2700 K"), "{text}");
    }

    #[test]
    fn temp_section_marks_color_mode_instead_of_fake_kelvin() {
        let mut app = app();
        app.lights[0].confirmed = Some(crate::proto::Pilot {
            r: Some(255),
            g: Some(0),
            b: Some(0),
            dimming: Some(70),
            ..Default::default()
        });
        app.lights[0].desired = Some(Desired::Color(255, 0, 0));
        let text = render_text(&app, 100, 30);
        let section = section_row(&text, "Temp");
        assert!(section.contains('—'), "{section}");
        assert!(section.contains("modo color"), "{section}");
        assert!(!text.contains("4000 K"), "{text}");
    }

    fn section_row(text: &str, title: &str) -> String {
        let rows: Vec<&str> = text.lines().collect();
        let Some(index) = rows.iter().position(|row| row.contains(title)) else {
            return String::new();
        };
        rows.get(index + 1).copied().unwrap_or_default().to_string()
    }

    #[test]
    fn renders_color_modal() {
        let mut app = app();
        app.lights[0].confirmed = Some(crate::proto::Pilot {
            r: Some(255),
            g: Some(0),
            b: Some(0),
            ..Default::default()
        });
        assert!(app.open_color_editor());
        let text = render_text(&app, 100, 30);
        assert!(text.contains("Editor de color"), "{text}");
        assert!(text.contains("#FF0000"), "{text}");
    }

    #[test]
    fn renders_scenes_modal() {
        let mut app = app();
        assert!(app.open_scenes());
        let text = render_text(&app, 100, 30);
        assert!(text.contains("Escenas"), "{text}");
        assert!(text.contains("Ocean"), "{text}");
    }

    #[test]
    fn renders_rename_error() {
        let mut app = app();
        assert!(app.open_rename());
        if let crate::tui::app::Modal::Rename(state) = &mut app.modal {
            state.input = String::new();
        }
        assert!(app.rename_candidate().is_err());
        let text = render_text(&app, 100, 30);
        assert!(text.contains("Renombrar"), "{text}");
        assert!(text.contains("vacío"), "{text}");
    }

    #[test]
    fn renders_discovery_modal_with_new_and_known() {
        let mut app = app();
        app.begin_discovery();
        let known = crate::discovery::DiscoveredLight {
            ip: "192.0.2.1".parse().unwrap(),
            mac: "a8bb50fa61f0".to_string(),
            pilot: crate::proto::Pilot {
                mac: "a8bb50fa61f0".to_string(),
                ..Default::default()
            },
            system: None,
            model: None,
        };
        let new = crate::discovery::DiscoveredLight {
            ip: "192.0.2.2".parse().unwrap(),
            mac: "a8bb50fa61f9".to_string(),
            pilot: crate::proto::Pilot {
                mac: "a8bb50fa61f9".to_string(),
                ..Default::default()
            },
            system: None,
            model: None,
        };
        app.set_discovery_results(vec![known, new]);
        let text = render_text(&app, 100, 30);
        assert!(text.contains("Descubrir"), "{text}");
        assert!(text.contains("Nuevas"), "{text}");
        assert!(text.contains("Conocidas"), "{text}");
        assert!(text.contains("a8bb50fa61f9"), "{text}");
    }
    #[test]
    fn header_reflects_keyboard_status() {
        let mut app = app();
        app.set_keyboard_ok(true);
        let text = render_text(&app, 100, 30);
        assert!(text.contains("teclado: OK"), "{text}");
        assert!(!text.contains("SYNC"), "{text}");

        app.set_keyboard_ok(false);
        let text = render_text(&app, 100, 30);
        assert!(text.contains("teclado: —"), "{text}");
    }

    #[test]
    fn ui_has_no_pendiente_m2b2() {
        let mut app = app();
        app.help = true;
        let text = render_text(&app, 100, 30);
        assert!(!text.contains("M2b2"), "{text}");
        assert!(!text.contains("pendiente M2b2"), "{text}");
    }
}
