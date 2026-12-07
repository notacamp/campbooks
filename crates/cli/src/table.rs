//! Plain columns: cells padded to the widest in their column, no box
//! drawing, the last column left as it is.

use crate::output::Out;

/// One line of a table.
pub struct Row {
    /// The cells, left to right.
    pub cells: Vec<String>,
    /// Draw the last cell in red (on a terminal that wants colour).
    pub alert: bool,
}

impl Row {
    /// A row of `cells`.
    pub fn new(cells: Vec<String>) -> Self {
        Self {
            cells,
            alert: false,
        }
    }

    /// The same row, its last cell drawn as an alert when `alert`.
    #[must_use]
    pub fn alert(mut self, alert: bool) -> Self {
        self.alert = alert;
        self
    }
}

/// `text` cut to `max` characters, with an ellipsis when it was longer, and
/// on one line.
pub fn clip(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let kept: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{}\u{2026}", kept.trim_end())
    }
}

/// The lines of `rows`, each starting with `indent`, columns two spaces
/// apart.
pub fn render(out: &Out, rows: &[Row], indent: &str) -> Vec<String> {
    let columns = rows.iter().map(|row| row.cells.len()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns.saturating_sub(1))
        .map(|at| {
            rows.iter()
                .filter_map(|row| row.cells.get(at))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            let mut line = String::from(indent);
            let last = row.cells.len().saturating_sub(1);
            for (at, cell) in row.cells.iter().enumerate() {
                if at == last {
                    if row.alert && !cell.is_empty() {
                        line.push_str(&out.alert(cell));
                    } else {
                        line.push_str(cell);
                    }
                } else {
                    line.push_str(cell);
                    let width = widths.get(at).copied().unwrap_or(0);
                    for _ in cell.chars().count()..width + 2 {
                        line.push(' ');
                    }
                }
            }
            line.trim_end().to_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(colour: bool) -> Out {
        let mut out = Out::new(
            Box::new(std::io::sink()),
            Box::new(std::io::sink()),
            true,
            colour,
        );
        out.json = false;
        out
    }

    #[test]
    fn columns_line_up_and_the_last_one_is_free() {
        let rows = [
            Row::new(vec!["Reply".into(), "Rita".into(), "Offsite".into()]),
            Row::new(vec!["Pay".into(), "Lumen Studio".into(), "Invoice".into()]),
            Row::new(vec!["Do".into(), String::new(), String::new()]),
        ];
        let lines = render(&out(false), &rows, "  ");
        assert_eq!(lines[0], "  Reply  Rita          Offsite");
        assert_eq!(lines[1], "  Pay    Lumen Studio  Invoice");
        assert_eq!(lines[2], "  Do");
    }

    #[test]
    fn only_the_last_cell_of_an_alert_row_is_coloured() {
        let rows = [Row::new(vec!["Do".into(), "late".into()]).alert(true)];
        assert_eq!(render(&out(false), &rows, "")[0], "Do  late");
        assert_eq!(
            render(&out(true), &rows, "")[0],
            "Do  \u{1b}[31mlate\u{1b}[0m"
        );
    }

    #[test]
    fn long_cells_are_cut_on_one_line() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("a  b\nc", 10), "a b c");
        assert_eq!(clip("abcdefghij", 5), "abcd\u{2026}");
        assert_eq!(clip("", 5), "");
    }
}
