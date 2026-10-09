//! Terminal output: colour when writing to a terminal (and `NO_COLOR` is
//! unset), plain text otherwise; boxed tables and panels.

use std::io::IsTerminal;

fn color_on(stderr: bool) -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if stderr {
        std::io::stderr().is_terminal()
    } else {
        std::io::stdout().is_terminal()
    }
}

#[derive(Clone, Copy)]
pub enum Style {
    Bold,
    Dim,
    Red,
    Green,
    Yellow,
    Cyan,
    Magenta,
    BoldRed,
    BoldGreen,
    BoldYellow,
    BoldCyan,
}

impl Style {
    fn code(self) -> &'static str {
        match self {
            Style::Bold => "1",
            Style::Dim => "2",
            Style::Red => "31",
            Style::Green => "32",
            Style::Yellow => "33",
            Style::Cyan => "36",
            Style::Magenta => "35",
            Style::BoldRed => "1;31",
            Style::BoldGreen => "1;32",
            Style::BoldYellow => "1;33",
            Style::BoldCyan => "1;36",
        }
    }
}

/// `text` in `style`, for stdout (`stderr = false`) or stderr.
pub fn paint(text: &str, style: Style, stderr: bool) -> String {
    if !color_on(stderr) {
        return text.to_string();
    }
    format!("\x1b[{}m{text}\x1b[0m", style.code())
}

pub fn out(text: &str, style: Style) -> String {
    paint(text, style, false)
}

pub fn err(text: &str, style: Style) -> String {
    paint(text, style, true)
}

fn visible_len(s: &str) -> usize {
    let mut n = 0;
    let mut in_esc = false;
    for c in s.chars() {
        if c == '\x1b' {
            in_esc = true;
        } else if in_esc {
            if c == 'm' {
                in_esc = false;
            }
        } else {
            n += 1;
        }
    }
    n
}

fn pad(s: &str, width: usize, right: bool) -> String {
    let fill = " ".repeat(width.saturating_sub(visible_len(s)));
    if right {
        format!("{fill}{s}")
    } else {
        format!("{s}{fill}")
    }
}

/// A boxed table; cells may already be painted.
pub struct Table {
    pub title: Option<String>,
    pub headers: Vec<String>,
    pub right: Vec<bool>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(title: &str, headers: &[&str]) -> Self {
        Self {
            title: (!title.is_empty()).then(|| title.to_string()),
            headers: headers.iter().map(|h| h.to_string()).collect(),
            right: vec![false; headers.len()],
            rows: Vec::new(),
        }
    }

    pub fn right_align(mut self, cols: &[usize]) -> Self {
        for c in cols {
            if let Some(r) = self.right.get_mut(*c) {
                *r = true;
            }
        }
        self
    }

    pub fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    pub fn render(&self) -> String {
        let cols = self
            .headers
            .len()
            .max(self.rows.iter().map(Vec::len).max().unwrap_or(0));
        let mut widths = vec![0; cols];
        for (i, h) in self.headers.iter().enumerate() {
            widths[i] = widths[i].max(visible_len(h));
        }
        for r in &self.rows {
            for (i, c) in r.iter().enumerate() {
                for line in c.lines() {
                    widths[i] = widths[i].max(visible_len(line));
                }
            }
        }
        let line = |l: &str, m: &str, r: &str| {
            format!(
                "{l}{}{r}\n",
                widths
                    .iter()
                    .map(|w| "─".repeat(w + 2))
                    .collect::<Vec<_>>()
                    .join(m)
            )
        };
        let mut s = String::new();
        if let Some(t) = &self.title {
            let total: usize = widths.iter().map(|w| w + 3).sum::<usize>() + 1;
            s.push_str(&format!(
                "{}\n",
                pad(&out(t, Style::Bold), total.max(visible_len(t)), false).trim_end()
            ));
        }
        s.push_str(&line("┌", "┬", "┐"));
        let draw = |cells: &[String], s: &mut String, header: bool| {
            let height = cells.iter().map(|c| c.lines().count().max(1)).max().unwrap_or(1);
            for li in 0..height {
                s.push('│');
                for (i, w) in widths.iter().enumerate() {
                    let cell = cells.get(i).map(String::as_str).unwrap_or("");
                    let text = cell.lines().nth(li).unwrap_or("");
                    let text = if header {
                        out(text, Style::Bold)
                    } else {
                        text.to_string()
                    };
                    s.push_str(&format!(
                        " {} │",
                        pad(
                            &text,
                            *w,
                            // A table with no headers has no alignment flags at all.
                            self.right.get(i).or(self.right.last()).copied().unwrap_or(false) && !header
                        )
                    ));
                }
                s.push('\n');
            }
        };
        if !self.headers.is_empty() {
            draw(&self.headers, &mut s, true);
            s.push_str(&line("├", "┼", "┤"));
        }
        for r in &self.rows {
            draw(r, &mut s, false);
        }
        s.push_str(&line("└", "┴", "┘"));
        s
    }
}

/// A titled box around some lines.
pub fn panel(title: &str, body: &str, style: Style) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let width = lines
        .iter()
        .map(|l| visible_len(l))
        .max()
        .unwrap_or(0)
        .max(visible_len(title) + 2);
    let top_fill = width + 2 - visible_len(title) - 2;
    let mut s = format!(
        "{}{}{}\n",
        out("╭─ ", style),
        out(title, style),
        out(&format!(" {}╮", "─".repeat(top_fill.saturating_sub(1))), style)
    );
    for l in lines {
        s.push_str(&format!(
            "{} {} {}\n",
            out("│", style),
            pad(l, width, false),
            out("│", style)
        ));
    }
    s.push_str(&out(&format!("╰{}╯", "─".repeat(width + 2)), style));
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_line_up() {
        let mut t = Table::new("", &["a", "bb"]).right_align(&[1]);
        t.row(vec!["xxx".into(), "1".into()]);
        let r = t.render();
        assert!(r.contains("│ xxx │  1 │"), "{r}");
        assert_eq!(visible_len("\x1b[1mab\x1b[0m"), 2);
    }

    #[test]
    fn headerless_tables_render() {
        // `morph connect` prints its result as a key/value table with no header row.
        let mut t = Table::new("Connected: demo", &[]);
        t.row(vec!["id".into(), "proj-1".into()]);
        let r = t.render();
        assert!(r.contains("│ id │ proj-1 │"), "{r}");
    }
}
