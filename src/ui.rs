//! Rendering. Reads `App`, never changes anything but widget scroll state.

use crate::actions::{human_bytes, short_date, thousands};
use crate::api::whole_secs;
use crate::app::{App, Detail, Focus, JobState, Modal, Screen, SortCol, Source};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Gauge, List, ListItem, Paragraph, Row, Table, Wrap,
};

const ACCENT: Color = Color::Cyan;
const MARK: Color = Color::Yellow;

pub fn draw(f: &mut Frame, app: &mut App) {
    let jobs_h = if app.jobs.is_empty() {
        0
    } else {
        (app.jobs.len().min(4) + 2) as u16
    };
    let [header, body, jobs, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(jobs_h),
        Constraint::Length(2),
    ])
    .areas(f.area());

    draw_header(f, app, header);
    match app.screen {
        Screen::List => draw_list(f, app, body),
        Screen::Detail => draw_detail(f, app, body),
    }
    if jobs_h > 0 {
        draw_jobs(f, app, jobs);
    }
    draw_footer(f, app, footer);

    if let Some(m) = app.modal.clone() {
        draw_modal(f, app, &m);
    }
    if let Some(p) = &app.prompt {
        let area = centered(f.area(), 70, 3);
        f.render_widget(Clear, area);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(format!(" {} ", p.kind.title()))
            .border_style(Style::new().fg(ACCENT));
        let inner = block.inner(area);
        f.render_widget(block, area);
        // Scroll horizontally so the cursor stays in the box.
        let w = inner.width.saturating_sub(1) as usize;
        let chars: Vec<char> = p.input.chars().collect();
        let start = p.cursor.saturating_sub(w);
        let shown: String = chars[start..].iter().take(w + 1).collect();
        f.render_widget(Paragraph::new(shown), inner);
        f.set_cursor_position((inner.x + (p.cursor - start) as u16, inner.y));
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let src = match &app.source {
        Source::Search if app.query.is_empty() => "search: (all)".to_string(),
        Source::Search => format!("search: {}", app.query),
        Source::User(u) if app.glob.is_some() => format!("group: {u}"),
        Source::User(u) => format!("user: {u}"),
    };
    let mut spans = vec![
        Span::styled(
            " Vagrant Registry Browser ",
            Style::new().bg(ACCENT).fg(Color::Black).bold(),
        ),
        Span::raw("  "),
        Span::styled(src, Style::new().fg(ACCENT)),
    ];
    if app.screen == Screen::Detail
        && let Some(d) = &app.detail
    {
        spans.push(Span::raw("  ›  "));
        spans.push(Span::styled(d.tag.clone(), Style::new().bold()));
    }
    if app.loading {
        spans.push(Span::styled("  ⟳ loading", Style::new().fg(MARK)));
    }
    if let Some(left) = app.client.pause_left() {
        spans.push(Span::styled(
            format!("  ⏸ rate limited, {} s", whole_secs(left)),
            Style::new().fg(Color::Red),
        ));
    }
    f.render_widget(Line::from(spans), area);
}

fn sort_label(app: &App) -> String {
    format!(
        "{} {}",
        app.sort.label(),
        if app.descending { "↓" } else { "↑" }
    )
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    let wide = area.width >= 150;
    let (table_area, info_area) = if wide {
        let [a, b] = Layout::horizontal([Constraint::Min(60), Constraint::Length(48)]).areas(area);
        (a, Some(b))
    } else {
        let [a, b] = Layout::vertical([Constraint::Min(5), Constraint::Length(9)]).areas(area);
        (a, Some(b))
    };

    let head_cell = |label: &str, col: Option<SortCol>| {
        let mut s = label.to_string();
        if col == Some(app.sort) {
            s += if app.descending { " ↓" } else { " ↑" };
            Cell::from(s).style(Style::new().fg(ACCENT).bold())
        } else {
            Cell::from(s).style(Style::new().bold())
        }
    };
    let header = Row::new(vec![
        Cell::from(" "),
        head_cell("Box", Some(SortCol::Name)),
        head_cell("Version", Some(SortCol::Version)),
        head_cell("Downloads", Some(SortCol::Downloads)),
        head_cell("Updated", Some(SortCol::Updated)),
        head_cell("Providers", None),
        head_cell("Description", None),
    ])
    .style(Style::new().underlined());

    let rows: Vec<Row> = app
        .view
        .iter()
        .map(|&i| {
            let b = &app.rows[i];
            let marked = app.selected.contains(&b.tag);
            let date = if app.sort == SortCol::Created {
                &b.created_at
            } else {
                &b.updated_at
            };
            let row = Row::new(vec![
                Cell::from(if marked { "●" } else { " " }).style(Style::new().fg(MARK)),
                Cell::from(b.tag.clone()),
                Cell::from(b.version_str().to_string()),
                Cell::from(thousands(b.downloads)),
                Cell::from(short_date(date.as_deref())),
                Cell::from(b.provider_names().join(",")),
                Cell::from(b.short_desc().replace(['\r', '\n'], " ")),
            ]);
            if marked {
                row.style(Style::new().fg(MARK))
            } else {
                row
            }
        })
        .collect();

    let mut filters: Vec<String> = vec![format!("sort: {}", sort_label(app))];
    if let Some(p) = app.provider {
        filters.push(format!("provider: {p}"));
    }
    if let Some(a) = app.arch {
        filters.push(format!("arch: {a}"));
    }
    if let Some(g) = &app.glob {
        filters.push(format!("match: {g}"));
    }
    if !app.filter.is_empty() {
        filters.push(format!("filter: \"{}\"", app.filter));
    }
    if !app.selected.is_empty() {
        filters.push(format!("{} marked", app.selected.len()));
    }
    let title = format!(
        " Boxes {}/{}{} ",
        app.view.len(),
        app.rows.len(),
        if app.has_more { "+" } else { "" }
    );

    let tag_w = app
        .view
        .iter()
        .map(|&i| app.rows[i].tag.chars().count())
        .max()
        .unwrap_or(10)
        .clamp(10, 36) as u16;
    let table = Table::new(
        rows,
        [
            Constraint::Length(1),
            Constraint::Length(tag_w),
            Constraint::Length(14),
            Constraint::Length(11),
            Constraint::Length(10),
            Constraint::Length(22),
            Constraint::Fill(1),
        ],
    )
    .header(header)
    .block(
        Block::bordered()
            .border_type(BorderType::Rounded)
            .title(title.bold())
            .title_bottom(Line::from(format!(" {} ", filters.join(" · "))).right_aligned()),
    )
    .row_highlight_style(
        Style::new()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("▶ ")
    .column_spacing(1);
    f.render_stateful_widget(table, table_area, &mut app.table);

    if let Some(info) = info_area {
        draw_info(f, app, info);
    }
}

fn kv<'a>(k: &'a str, v: String) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{k:<11}"), Style::new().fg(Color::Gray)),
        Span::raw(v),
    ])
}

fn draw_info(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Info ");
    let Some(b) = app.current_row() else {
        let msg = if app.loading {
            "loading…"
        } else {
            "no boxes — press / to search"
        };
        f.render_widget(Paragraph::new(msg).block(block), area);
        return;
    };
    let mut lines = vec![
        Line::from(Span::styled(b.tag.clone(), Style::new().fg(ACCENT).bold())),
        kv("version", b.version_str().to_string()),
        kv("downloads", thousands(b.downloads)),
        kv("created", short_date(b.created_at.as_deref())),
        kv("updated", short_date(b.updated_at.as_deref())),
    ];
    if let Some(v) = &b.current_version {
        let provs: Vec<String> = v
            .providers
            .iter()
            .map(|p| format!("{}/{}", p.name, p.arch()))
            .collect();
        lines.push(kv("providers", provs.join(", ")));
    }
    lines.push(Line::raw(""));
    lines.extend(Text::raw(b.short_desc().replace('\r', "")).lines);
    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        "Enter: open page · o: open in browser",
        Style::new().fg(Color::Gray),
    )));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

fn draw_detail(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(d) = app.detail.as_mut() else { return };
    let block = Block::bordered().border_type(BorderType::Rounded);
    let Some(b) = d.data.clone() else {
        let msg = match &d.error {
            Some(e) => Line::from(Span::styled(
                format!("error: {e}"),
                Style::new().fg(Color::Red),
            )),
            None => Line::raw(format!("loading {}…", d.tag)),
        };
        f.render_widget(
            Paragraph::new(msg).block(block.title(format!(" {} ", d.tag))),
            area,
        );
        return;
    };

    let [top, bottom] =
        Layout::vertical([Constraint::Percentage(45), Constraint::Min(8)]).areas(area);
    let [meta, desc] = Layout::horizontal([Constraint::Length(46), Constraint::Min(30)]).areas(top);

    // Overview
    let nver = d.version_list(&b).len();
    let mut lines = vec![
        Line::from(vec![
            Span::styled(b.username.clone(), Style::new().fg(Color::Gray)),
            Span::raw(" / "),
            Span::styled(b.name.clone(), Style::new().fg(ACCENT).bold()),
        ]),
        Line::raw(""),
        kv("current", b.version_str().to_string()),
        kv("versions", nver.to_string()),
        kv("downloads", thousands(b.downloads)),
        kv("created", short_date(b.created_at.as_deref())),
        kv("updated", short_date(b.updated_at.as_deref())),
        kv("providers", b.provider_names().join(", ")),
        kv("archs", b.arch_names().join(", ")),
        Line::raw(""),
        Line::from(Span::styled("vagrant init", Style::new().fg(Color::Gray))),
        Line::from(Span::styled(
            format!("  vagrant init {}", b.tag),
            Style::new().fg(Color::Green),
        )),
    ];
    lines.push(Line::from(Span::styled(
        b.portal_url(),
        Style::new().fg(Color::Blue).underlined(),
    )));
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .title(" Overview "),
        ),
        meta,
    );

    // Description: box description, then the selected version's notes.
    let mut text = b.description_markdown.clone().unwrap_or_default();
    if let Some(v) = d.version()
        && let Some(vd) = v
            .description_markdown
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    {
        text += &format!("\n\n── v{} ──\n{vd}", v.version);
    }
    let text = text.replace('\r', "");
    f.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .scroll((d.desc_scroll, 0))
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .title(" Description ")
                    .title_bottom(Line::from(" PgUp/PgDn scroll ").right_aligned()),
            ),
        desc,
    );

    // Versions + providers
    let [vers_area, prov_area] =
        Layout::horizontal([Constraint::Length(34), Constraint::Min(40)]).areas(bottom);
    let focus_style = |f: Focus| {
        if d.focus == f {
            Style::new().fg(ACCENT)
        } else {
            Style::new()
        }
    };
    let items: Vec<ListItem> = d
        .version_list(&b)
        .iter()
        .map(|v| {
            let status = v.status.as_deref().unwrap_or("");
            let mut spans = vec![Span::raw(format!("{:<16}", v.version))];
            spans.push(Span::styled(
                format!(" {}", short_date(v.created_at.as_deref())),
                Style::new().fg(Color::Gray),
            ));
            if !status.is_empty() && status != "active" {
                spans.push(Span::styled(
                    format!(" {status}"),
                    Style::new().fg(Color::Red),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let list = List::new(items)
        .block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .title(" Versions ")
                .border_style(focus_style(Focus::Versions)),
        )
        .highlight_style(Style::new().bg(Color::DarkGray).bold())
        .highlight_symbol("▶ ");
    let mut vstate = d.versions;
    f.render_stateful_widget(list, vers_area, &mut vstate);
    d.versions = vstate;

    draw_providers(f, d, prov_area, focus_style(Focus::Providers));
}

fn draw_providers(f: &mut Frame, d: &mut Detail, area: Rect, border: Style) {
    let version = d.version().cloned();
    let title = match &version {
        Some(v) => format!(" Providers of {} ", v.version),
        None => " Providers ".into(),
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .border_style(border)
        .title_bottom(
            Line::from(" d download · b box add · i Vagrantfile · x export ").right_aligned(),
        );
    let Some(v) = version else {
        f.render_widget(block, area);
        return;
    };
    let [table_area, url_area] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(2)]).areas(block.inner(area));
    f.render_widget(block, area);

    let header = Row::new(["Provider", "Arch", "Default", "Hosted", "Checksum"])
        .style(Style::new().bold().underlined());
    let rows: Vec<Row> = v
        .providers
        .iter()
        .map(|p| {
            Row::new(vec![
                p.name.clone(),
                p.arch().to_string(),
                if p.default_architecture {
                    "✔".into()
                } else {
                    String::new()
                },
                if p.hosted {
                    "yes".into()
                } else {
                    "external".into()
                },
                p.checksum()
                    .map(|(k, s)| format!("{k}:{s}"))
                    .unwrap_or_else(|| "-".into()),
            ])
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Length(9),
            Constraint::Fill(1),
        ],
    )
    .header(header)
    .row_highlight_style(Style::new().bg(Color::DarkGray).bold())
    .highlight_symbol("▶ ");
    f.render_stateful_widget(table, table_area, &mut d.providers);

    let url = v
        .providers
        .get(d.providers.selected().unwrap_or(0))
        .and_then(|p| p.url())
        .unwrap_or("(no download URL)")
        .to_string();
    // URLs have no spaces to wrap at, so break them by width.
    let w = url_area.width.max(1) as usize;
    let chars: Vec<char> = url.chars().collect();
    let lines: Vec<Line> = chars
        .chunks(w)
        .map(|c| Line::raw(c.iter().collect::<String>()))
        .collect();
    f.render_widget(Paragraph::new(lines).fg(Color::Blue), url_area);
}

fn draw_jobs(f: &mut Frame, app: &App, area: Rect) {
    let running = app.running_jobs();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(format!(" Jobs ({running} running) — l: log "));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let start = app.jobs.len().saturating_sub(inner.height as usize);
    for (row, job) in app.jobs[start..].iter().enumerate() {
        let r = Rect {
            y: inner.y + row as u16,
            height: 1,
            ..inner
        };
        let [label_area, bar_area] =
            Layout::horizontal([Constraint::Percentage(45), Constraint::Fill(1)]).areas(r);
        f.render_widget(Paragraph::new(job.label.clone()), label_area);
        match &job.state {
            JobState::Running => match job.total {
                Some(t) if t > 0 => {
                    let ratio = (job.done as f64 / t as f64).clamp(0.0, 1.0);
                    f.render_widget(
                        Gauge::default()
                            .ratio(ratio)
                            .label(format!("{} / {}", human_bytes(job.done), human_bytes(t)))
                            .gauge_style(Style::new().fg(ACCENT).bg(Color::Black)),
                        bar_area,
                    );
                }
                _ => {
                    let s = job.last_line.clone().unwrap_or_else(|| {
                        if job.done > 0 {
                            human_bytes(job.done)
                        } else {
                            "running…".into()
                        }
                    });
                    f.render_widget(Paragraph::new(s).fg(MARK), bar_area);
                }
            },
            JobState::Done(s) => {
                f.render_widget(Paragraph::new(format!("✔ {s}")).fg(Color::Green), bar_area)
            }
            JobState::Failed(e) => {
                f.render_widget(Paragraph::new(format!("✘ {e}")).fg(Color::Red), bar_area)
            }
        }
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let keys = match app.screen {
        Screen::List => {
            "/ search  f filter  s sort  r reverse  p provider  a arch  u user  space mark  v all  Enter open  i Vagrantfile  x export  ? help  q quit"
        }
        Screen::Detail => {
            "Tab focus  ↑↓ move  d download  b box add  i Vagrantfile  x export  o browser  U user's boxes  C cancel  Esc back  ? help"
        }
    };
    let [status, help] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let status_style = if app.status.starts_with("error") || app.status.starts_with('✘') {
        Style::new().fg(Color::Red)
    } else {
        Style::new().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(app.status.clone()).style(status_style),
        status,
    );
    f.render_widget(
        Paragraph::new(keys).style(Style::new().fg(Color::DarkGray)),
        help,
    );
}

const HELP: &[(&str, &str)] = &[
    ("List", ""),
    ("/", "search the registry; user/name jumps to a box"),
    ("", "  bento/ or ^bento: every box in a group"),
    ("", "  bento/ubuntu*26.04*: a group, names matching * and ?"),
    ("", "  ubuntu*26.04*: search all groups, names matching"),
    ("f", "filter loaded rows by text (Esc clears)"),
    ("s / r", "cycle sort column / reverse order"),
    ("p / a", "cycle provider / architecture filter"),
    (
        "u / U",
        "browse a user's boxes / the highlighted box's owner",
    ),
    ("n", "load more boxes (also at the bottom of the list)"),
    ("space / v / c", "mark box / mark all visible / clear marks"),
    ("Enter", "open box page"),
    ("i", "write a Vagrantfile for marked boxes (multi-machine)"),
    ("x", "export marked boxes with vagrant-registry-export"),
    ("o", "open the box page in a web browser"),
    ("R", "reload from the registry, not from memory"),
    ("", ""),
    ("Box page", ""),
    ("Tab", "switch between versions and providers"),
    ("d", "download the selected provider's .box file"),
    ("b", "vagrant box add for the selected version/provider"),
    (
        "i / x",
        "Vagrantfile / export for the selected version/provider",
    ),
    ("R", "reload the page from the registry"),
    ("C", "cancel running downloads"),
    ("Esc", "back to the list"),
    ("", ""),
    ("Prompts", ""),
    (
        "← → Home End",
        "move the cursor; Backspace / Del edit at it",
    ),
    (
        "Ctrl-U / K / W",
        "delete to start / to end / the word before",
    ),
    ("", ""),
    ("Anywhere", ""),
    ("l", "show the log of commands and job output"),
    ("q / Ctrl-C", "quit"),
];

fn draw_modal(f: &mut Frame, app: &App, m: &Modal) {
    let (title, lines, hint): (String, Vec<Line>, &str) = match m {
        Modal::Help => (
            "Help".into(),
            HELP.iter()
                .map(|(k, v)| {
                    if v.is_empty() {
                        Line::from(Span::styled(k.to_string(), Style::new().fg(ACCENT).bold()))
                    } else {
                        Line::from(vec![
                            Span::styled(format!("  {k:<16}"), Style::new().bold()),
                            Span::raw(*v),
                        ])
                    }
                })
                .collect(),
            " any key to close ",
        ),
        Modal::Log => {
            let ls: Vec<Line> = if app.log.is_empty() {
                vec![Line::raw("(empty)")]
            } else {
                app.log.iter().map(|l| Line::raw(l.clone())).collect()
            };
            ("Log".into(), ls, " C clear · any key to close ")
        }
        Modal::Message { title, lines } => (
            title.clone(),
            lines.iter().map(|l| Line::raw(l.clone())).collect(),
            " any key to close ",
        ),
        Modal::Confirm { title, lines, .. } => (
            title.clone(),
            lines.iter().map(|l| Line::raw(l.clone())).collect(),
            " y / Enter: confirm · any other key: cancel ",
        ),
    };
    let area = f.area();
    let h = (lines.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(5);
    let rect = centered(area, 90, h);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::new().fg(ACCENT))
        .title(format!(" {title} ").bold())
        .title_bottom(Line::from(hint).right_aligned());
    // Keep the tail of long content (the log) in view.
    let inner_h = rect.inner(Margin::new(1, 1)).height as usize;
    let scroll = if matches!(m, Modal::Log) {
        lines.len().saturating_sub(inner_h) as u16
    } else {
        0
    };
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        rect,
    );
}

fn centered(area: Rect, width_pct: u16, height: u16) -> Rect {
    let w = (area.width * width_pct / 100).max(30).min(area.width);
    let h = height.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{BoxSummary, Client, Provider, Version};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;

    fn screen_text(t: &Terminal<TestBackend>) -> String {
        let buf = t.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s += buf[(x, y)].symbol();
            }
            s.push('\n');
        }
        s
    }

    #[test]
    fn renders_list_and_detail() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(
            Client::new().unwrap(),
            tx,
            "ubuntu".into(),
            PathBuf::from("dl"),
        );
        let b = BoxSummary {
            tag: "bento/ubuntu-26.04".into(),
            username: "bento".into(),
            name: "ubuntu-26.04".into(),
            downloads: 4321,
            short_description: Some("Vanilla Ubuntu".into()),
            current_version: Some(Version {
                version: "202606.01.0".into(),
                providers: vec![Provider {
                    name: "virtualbox".into(),
                    architecture: Some("amd64".into()),
                    download_url: Some("https://example/x.box".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        app.rows = vec![b.clone()];
        app.rebuild_view();

        let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen_text(&term);
        assert!(s.contains("bento/ubuntu-26.04"), "{s}");
        assert!(s.contains("4,321"));
        assert!(s.contains("Boxes 1/1"));

        app.on_key(crossterm::event::KeyEvent::from(
            crossterm::event::KeyCode::Enter,
        ));
        assert_eq!(app.screen, Screen::Detail);
        app.detail.as_mut().unwrap().data = Some(b);
        term.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen_text(&term);
        assert!(s.contains("Providers of 202606.01.0"), "{s}");
        assert!(s.contains("https://example/x.box"));
        assert!(s.contains("vagrant init bento/ubuntu-26.04"));
    }

    #[test]
    fn title_bar_counts_down_a_rate_limit() {
        use crate::api::fake;
        let (base, _rx) = fake::serve(vec![(429, fake::RATE_LIMITED.into())]);
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(
            Client::with_base(base),
            tx,
            String::new(),
            PathBuf::from("dl"),
        );
        let mut term = Terminal::new(TestBackend::new(140, 40)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        assert!(!screen_text(&term).contains("rate limited"));
        app.client.user_boxes("bento").unwrap_err();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen_text(&term);
        assert!(s.contains("rate limited, 7 s"), "{s}");
    }

    /// Renders the real bento/ubuntu-26.04 page: `cargo test live_detail -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_detail_render() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let client = Client::new().unwrap();
        let mut app = App::new(client.clone(), tx, String::new(), PathBuf::from("dl"));
        app.screen = Screen::Detail;
        app.detail = Some(crate::app::Detail {
            tag: "bento/ubuntu-26.04".into(),
            data: Some(client.box_detail("bento", "ubuntu-26.04").unwrap()),
            error: None,
            reloading: false,
            versions: ratatui::widgets::ListState::default().with_selected(Some(0)),
            providers: ratatui::widgets::TableState::default().with_selected(Some(3)),
            focus: Focus::Providers,
            desc_scroll: 0,
        });
        let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        println!("{}", screen_text(&term));
    }
}
