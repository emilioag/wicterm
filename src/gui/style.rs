//! Shapes of the views (tables, buttons, fields), resolved from the window
//! theme and `[style]`. Views read their sizes from here instead of fixed
//! numbers, so a theme can change how they look without changing them.

use crate::config::{StyleConfig, ThemeName};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLines {
    All,
    Rows,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// Height of a table row, in text lines.
    pub row_h: f32,
    /// Height of a button or a text field, in text lines.
    pub control_h: f32,
    /// Corner radius, as a fraction of a control's height.
    pub radius: f32,
    pub grid: GridLines,
    /// Every other table row a shade lighter.
    pub zebra: bool,
    /// Labels, buttons and lists in the system's proportional font.
    pub proportional: bool,
    /// Buttons with a 1 px border around their fill.
    pub bordered: bool,
    /// The title bar shows a status capsule (project, branch, tab) and
    /// buttons; else the tab's title alone.
    pub status_bar_title: bool,
}

impl Style {
    pub fn resolve(theme: ThemeName, cfg: &StyleConfig) -> Self {
        let mut s = match theme {
            ThemeName::Wicterm | ThemeName::Classic => {
                Style { row_h: 1.55, control_h: 1.5, radius: 0.25, grid: GridLines::None, zebra: false, proportional: false, bordered: false, status_bar_title: false }
            }
            ThemeName::Nativo => Style { row_h: 1.9, control_h: 1.7, radius: 0.28, grid: GridLines::Rows, zebra: true, proportional: true, bordered: true, status_bar_title: true },
        };
        match cfg.density.as_deref() {
            Some("compact") => {
                s.row_h = 1.55;
                s.control_h = 1.5;
            }
            Some("comfortable") => {
                s.row_h = 1.9;
                s.control_h = 1.7;
            }
            _ => {}
        }
        if let Some(r) = cfg.radius {
            s.radius = r.clamp(0.0, 0.5);
        }
        match cfg.grid_lines.as_deref() {
            Some("all") => s.grid = GridLines::All,
            Some("rows") => s.grid = GridLines::Rows,
            Some("none") => s.grid = GridLines::None,
            _ => {}
        }
        if let Some(z) = cfg.zebra {
            s.zebra = z;
        }
        if let Some(p) = cfg.proportional {
            s.proportional = p;
        }
        if let Some(b) = cfg.button_border {
            s.bordered = b;
        }
        match cfg.titlebar.as_deref() {
            Some("status") => s.status_bar_title = true,
            Some("title") => s.status_bar_title = false,
            _ => {}
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_defaults_and_overrides() {
        let w = Style::resolve(ThemeName::Wicterm, &StyleConfig::default());
        assert_eq!((w.row_h, w.grid, w.zebra), (1.55, GridLines::None, false));
        let n = Style::resolve(ThemeName::Nativo, &StyleConfig::default());
        assert!(n.row_h > w.row_h && n.zebra && n.proportional && !w.proportional);
        let cfg = StyleConfig { density: Some("compact".into()), zebra: Some(false), grid_lines: Some("all".into()), radius: Some(9.0), proportional: Some(false), button_border: None, titlebar: Some("title".into()), sidebar: None };
        let c = Style::resolve(ThemeName::Nativo, &cfg);
        assert_eq!((c.row_h, c.zebra, c.grid, c.radius), (1.55, false, GridLines::All, 0.5));
        assert!(c.bordered && !c.status_bar_title && n.status_bar_title);
    }
}
