//! Color editing on the Settings Appearance page: start from a theme and
//! change any terminal or interface color. The edited colors are saved with
//! the settings (`AppSettings::style`); picking another theme replaces them.

use crate::settings::{default_pane_separator, default_prompt_separator, ThemeStyle};
use gtk4::gdk::RGBA;
use gtk4::glib::{self, clone};
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, ColorDialog, ColorDialogButton, Grid, Label, Orientation, Widget,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A color the editor can change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    TerminalFg,
    TerminalBg,
    Palette(usize),
    FgPrimary,
    FgMuted,
    Accent,
    Links,
    Warning,
    Danger,
    WindowBg,
    PaneSeparator,
    PromptSeparator,
}

const ANSI_NAMES: [&str; 8] = [
    "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
];

impl Field {
    /// Colors with an opacity of their own.
    fn has_alpha(self) -> bool {
        matches!(
            self,
            Field::TerminalBg | Field::WindowBg | Field::PaneSeparator | Field::PromptSeparator
        )
    }

    pub fn read(self, style: &ThemeStyle) -> RGBA {
        match self {
            Field::TerminalFg => parse(&style.terminal_fg),
            Field::TerminalBg => {
                let [r, g, b, a] = style.terminal_bg;
                RGBA::new(r, g, b, a)
            }
            Field::Palette(i) => parse(&style.palette[i]),
            Field::FgPrimary => parse(&style.fg_primary),
            Field::FgMuted => parse(&style.fg_muted),
            Field::Accent => parse(&style.accent_green),
            Field::Links => parse(&style.accent_blue),
            Field::Warning => parse(&style.warning),
            Field::Danger => parse(&style.danger),
            Field::PaneSeparator => parse(&style.pane_separator),
            Field::PromptSeparator => parse(&style.prompt_separator),
            Field::WindowBg => {
                let [r, g, b, a] = style.chrome_fill;
                RGBA::new(r as f32, g as f32, b as f32, a as f32)
            }
        }
    }

    pub fn write(self, style: &mut ThemeStyle, color: &RGBA) {
        let hex = to_hex(color);
        match self {
            Field::TerminalFg => style.terminal_fg = hex,
            Field::TerminalBg => {
                style.terminal_bg = [color.red(), color.green(), color.blue(), color.alpha()]
            }
            Field::Palette(i) => style.palette[i] = hex,
            Field::FgPrimary => {
                style.border_subtle = format!("alpha({hex}, 0.12)");
                // The separators follow the text unless set on their own.
                if style.pane_separator == default_pane_separator(&style.fg_primary) {
                    style.pane_separator = default_pane_separator(&hex);
                }
                if style.prompt_separator == default_prompt_separator(&style.fg_primary) {
                    style.prompt_separator = default_prompt_separator(&hex);
                }
                style.fg_primary = hex;
            }
            Field::FgMuted => style.fg_muted = hex,
            Field::Accent => {
                // The active tab's outline follows the accent unless the
                // theme set its own.
                if style.tab_border_active == style.accent_green {
                    style.tab_border_active = hex.clone();
                }
                style.accent_green = hex;
            }
            Field::Links => style.accent_blue = hex,
            Field::Warning => style.warning = hex,
            Field::Danger => style.danger = hex,
            Field::PaneSeparator => style.pane_separator = with_alpha(&hex, color.alpha()),
            Field::PromptSeparator => style.prompt_separator = with_alpha(&hex, color.alpha()),
            Field::WindowBg => {
                style.chrome_fill = [
                    f64::from(color.red()),
                    f64::from(color.green()),
                    f64::from(color.blue()),
                    f64::from(color.alpha()),
                ];
                derive_surfaces(style, &hex);
            }
        }
    }
}

/// The panels, tabs, menus and Settings follow the window background,
/// tinted a little toward the text color so they still stand apart.
fn derive_surfaces(style: &mut ThemeStyle, bg: &str) {
    let fg = to_hex(&parse(&style.fg_primary));
    style.bg_glass = format!("alpha({bg}, 0.85)");
    style.bg_tab = format!("alpha(mix({bg}, {fg}, 0.12), 0.85)");
    style.ask_panel_bg = format!("alpha(mix({bg}, {fg}, 0.03), 0.96)");
    style.ask_prompt_bg = format!("alpha(mix({bg}, {fg}, 0.08), 0.9)");
    style.popover_bg = format!("alpha(mix({bg}, {fg}, 0.05), 0.97)");
    style.settings_bg = format!("alpha(mix({bg}, {fg}, 0.03), 0.98)");
}

/// GTK's `alpha(color, opacity)`, as themes write see-through colors.
fn with_alpha(hex: &str, alpha: f32) -> String {
    format!("alpha({hex}, {:.2})", alpha.clamp(0.0, 1.0))
}

/// A color as themes write them, `alpha(color, opacity)` included (which
/// only GTK's CSS understands on its own).
fn parse(text: &str) -> RGBA {
    let inner = text
        .trim()
        .strip_prefix("alpha(")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|rest| rest.rsplit_once(','));
    if let Some((color, alpha)) = inner {
        if let (Ok(color), Ok(alpha)) = (RGBA::parse(color.trim()), alpha.trim().parse::<f32>()) {
            return color.with_alpha(color.alpha() * alpha.clamp(0.0, 1.0));
        }
    }
    RGBA::parse(text).unwrap_or(RGBA::new(0.5, 0.5, 0.5, 1.0))
}

/// `#rrggbb`, the form every bundled theme uses (opacity is kept elsewhere).
pub fn to_hex(color: &RGBA) -> String {
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(color.red()),
        channel(color.green()),
        channel(color.blue())
    )
}

/// Whether `style` differs from the theme it started from.
pub fn is_customized(style: &ThemeStyle, theme_id: &str) -> bool {
    let preset = ThemeStyle::preset(theme_id);
    serde_json::to_value(style).ok() != serde_json::to_value(&preset).ok()
}

pub struct ThemeEditor {
    style: RefCell<ThemeStyle>,
    theme_id: RefCell<String>,
    buttons: RefCell<Vec<(Field, ColorDialogButton)>>,
    /// Set while buttons are being updated from the style, so that doesn't
    /// count as an edit.
    loading: Cell<bool>,
    reset: Button,
    on_change: Box<dyn Fn(&ThemeStyle)>,
}

impl ThemeEditor {
    /// The editor and the widgets for the Appearance page. `on_change` gets
    /// the edited style after every change (for the live preview).
    pub fn build(
        style: &ThemeStyle,
        theme_id: &str,
        on_change: impl Fn(&ThemeStyle) + 'static,
    ) -> (Rc<Self>, Vec<Widget>) {
        let reset = Button::with_label("Reset Colors to Theme");
        reset.add_css_class("settings-btn");
        reset.set_halign(Align::Start);

        let editor = Rc::new(Self {
            style: RefCell::new(style.clone()),
            theme_id: RefCell::new(theme_id.to_string()),
            buttons: RefCell::new(Vec::new()),
            loading: Cell::new(false),
            reset: reset.clone(),
            on_change: Box::new(on_change),
        });

        let terminal_rows = [
            editor.color_row("Text", Field::TerminalFg),
            editor.color_row("Background", Field::TerminalBg),
            editor.palette_row(),
        ];
        let interface_rows = [
            editor.color_row("Text", Field::FgPrimary),
            editor.color_row("Dim text", Field::FgMuted),
            editor.color_row("Accent", Field::Accent),
            editor.color_row("Links", Field::Links),
            editor.color_row("Warnings", Field::Warning),
            editor.color_row("Errors", Field::Danger),
            editor.color_row("Window background", Field::WindowBg),
            editor.color_row("Line between panes", Field::PaneSeparator),
            editor.color_row("Line between commands", Field::PromptSeparator),
        ];

        reset.connect_clicked(clone!(
            #[weak]
            editor,
            move |_| {
                let theme = editor.theme_id.borrow().clone();
                editor.load_theme(&theme);
            }
        ));
        editor.load(style);

        let widgets = vec![
            crate::settings_ui::group(Some("Terminal colors"), &terminal_rows),
            crate::settings_ui::group(Some("Window colors"), &interface_rows),
            crate::settings_ui::hint("Changed colors are kept with your settings. Choosing another theme starts over from its colors."),
            reset.upcast(),
        ];
        (editor, widgets)
    }

    /// The colors as edited.
    pub fn style(&self) -> ThemeStyle {
        self.style.borrow().clone()
    }

    /// Start over from a theme's own colors (another theme was picked, or
    /// Reset).
    pub fn load_theme(&self, theme_id: &str) {
        *self.theme_id.borrow_mut() = theme_id.to_string();
        let mut style = ThemeStyle::preset(theme_id);
        style.normalize();
        self.load(&style);
        (self.on_change)(&style);
    }

    /// Edit `style`, which started as `theme_id`.
    pub fn load_style(&self, theme_id: &str, style: &ThemeStyle) {
        *self.theme_id.borrow_mut() = theme_id.to_string();
        self.load(style);
        (self.on_change)(style);
    }

    fn load(&self, style: &ThemeStyle) {
        *self.style.borrow_mut() = style.clone();
        self.loading.set(true);
        for (field, button) in self.buttons.borrow().iter() {
            button.set_rgba(&field.read(style));
        }
        self.loading.set(false);
        self.show_customized();
    }

    fn show_customized(&self) {
        let customized = is_customized(&self.style.borrow(), &self.theme_id.borrow());
        self.reset.set_sensitive(customized);
    }

    fn button(self: &Rc<Self>, field: Field, tooltip: &str) -> ColorDialogButton {
        let dialog = ColorDialog::new();
        dialog.set_with_alpha(field.has_alpha());
        dialog.set_title(tooltip);
        let button = ColorDialogButton::new(Some(dialog));
        button.add_css_class("settings-color");
        button.set_tooltip_text(Some(tooltip));
        button.set_valign(Align::Center);
        button.connect_rgba_notify(clone!(
            #[weak(rename_to = editor)]
            self,
            move |button| {
                if editor.loading.get() {
                    return;
                }
                let style = {
                    let mut style = editor.style.borrow_mut();
                    field.write(&mut style, &button.rgba());
                    style.clone()
                };
                editor.show_customized();
                (editor.on_change)(&style);
            }
        ));
        self.buttons.borrow_mut().push((field, button.clone()));
        button
    }

    fn color_row(self: &Rc<Self>, title: &str, field: Field) -> Widget {
        let button = self.button(field, title);
        let line = GtkBox::new(Orientation::Horizontal, 16);
        line.add_css_class("settings-row");
        let label = Label::new(Some(title));
        label.add_css_class("settings-row-title");
        label.set_xalign(0.0);
        label.set_hexpand(true);
        line.append(&label);
        line.append(&button);
        line.upcast()
    }

    /// The 16 ANSI colors: normal on top, bright below.
    fn palette_row(self: &Rc<Self>) -> Widget {
        let grid = Grid::new();
        grid.set_column_spacing(6);
        grid.set_row_spacing(6);
        for (row, kind) in ["Normal", "Bright"].iter().enumerate() {
            let label = Label::new(Some(kind));
            label.add_css_class("settings-row-description");
            label.set_xalign(0.0);
            label.set_margin_end(6);
            grid.attach(&label, 0, row as i32, 1, 1);
            for (col, name) in ANSI_NAMES.iter().enumerate() {
                let index = row * 8 + col;
                let tooltip = if row == 0 {
                    name.to_string()
                } else {
                    format!("Bright {}", name.to_lowercase())
                };
                let button = self.button(Field::Palette(index), &tooltip);
                button.add_css_class("settings-swatch");
                grid.attach(&button, col as i32 + 1, row as i32, 1, 1);
            }
        }
        let line = GtkBox::new(Orientation::Vertical, 10);
        line.add_css_class("settings-row");
        let title = Label::new(Some("Palette"));
        title.add_css_class("settings-row-title");
        title.set_xalign(0.0);
        line.append(&title);
        line.append(&grid);
        line.upcast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_write_back_as_hex_and_keep_opacity_apart() {
        let mut style = ThemeStyle::default();
        let red = RGBA::new(1.0, 0.0, 0.0, 1.0);
        Field::Palette(1).write(&mut style, &red);
        assert_eq!(style.palette[1], "#ff0000");
        assert_eq!(Field::Palette(1).read(&style), red);

        let glass = RGBA::new(0.2, 0.4, 0.6, 0.5);
        Field::TerminalBg.write(&mut style, &glass);
        assert_eq!(style.terminal_bg, [0.2, 0.4, 0.6, 0.5]);
        assert_eq!(Field::TerminalBg.read(&style), glass);
    }

    #[test]
    fn accent_carries_the_active_tab_outline_along() {
        let mut style = ThemeStyle::default();
        style.tab_border_active = style.accent_green.clone();
        Field::Accent.write(&mut style, &RGBA::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(style.accent_green, "#0000ff");
        assert_eq!(style.tab_border_active, "#0000ff");
    }

    #[test]
    fn window_background_carries_the_panels_along() {
        let mut style = ThemeStyle {
            fg_primary: "#ffffff".into(),
            ..ThemeStyle::default()
        };
        Field::WindowBg.write(&mut style, &RGBA::new(1.0, 0.0, 0.0, 0.9));
        assert_eq!(style.bg_glass, "alpha(#ff0000, 0.85)");
        assert_eq!(
            style.ask_panel_bg,
            "alpha(mix(#ff0000, #ffffff, 0.03), 0.96)"
        );
        assert!(style
            .to_css()
            .contains("@define-color bg_tab alpha(mix(#ff0000, #ffffff, 0.12), 0.85);"));
    }

    #[test]
    fn separators_follow_the_text_until_set() {
        let mut style = ThemeStyle::preset(&crate::settings::default_theme_id());
        style.normalize();
        Field::FgPrimary.write(&mut style, &RGBA::new(1.0, 0.0, 0.0, 1.0));
        assert_eq!(style.pane_separator, "alpha(#ff0000, 0.40)");
        assert_eq!(style.prompt_separator, "alpha(#ff0000, 0.18)");

        let blue = RGBA::new(0.0, 0.0, 1.0, 0.5);
        Field::PaneSeparator.write(&mut style, &blue);
        assert_eq!(style.pane_separator, "alpha(#0000ff, 0.50)");
        assert_eq!(Field::PaneSeparator.read(&style), blue);
        Field::FgPrimary.write(&mut style, &RGBA::new(0.0, 1.0, 0.0, 1.0));
        assert_eq!(style.pane_separator, "alpha(#0000ff, 0.50)");
        assert_eq!(style.prompt_separator, "alpha(#00ff00, 0.18)");
    }

    #[test]
    fn edits_count_as_customized() {
        let theme = crate::settings::default_theme_id();
        let mut style = ThemeStyle::preset(&theme);
        style.normalize();
        assert!(!is_customized(&style, &theme));
        Field::TerminalFg.write(&mut style, &RGBA::new(0.1, 0.2, 0.3, 1.0));
        assert!(is_customized(&style, &theme));
    }
}
