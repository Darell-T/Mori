use std::{
    env, fs,
    path::{Path, PathBuf},
};

use gpui::SharedString;
use serde_json::{Map, Value};

use crate::{
    code::{CodePalette, Paint, Token},
    theme::{Appearance, Glass, Palette, hex},
    zed,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    Kratos,
    Popular,
    VsCode,
    Zed,
}

impl Source {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kratos => "Kratos",
            Self::Popular => "Popular",
            Self::VsCode => "From VS Code",
            Self::Zed => "From Zed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Theme {
    pub(crate) name: SharedString,
    pub(crate) source: Source,
    pub(crate) palette: Palette,
    pub(crate) code: CodePalette,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    System,
    Light,
    #[default]
    Dark,
}

impl Mode {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ThemeChoice {
    pub(crate) mode: Mode,
    pub(crate) light: SharedString,
    pub(crate) dark: SharedString,
    pub(crate) glass: Glass,
}

impl Default for ThemeChoice {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            light: KRATOS_LIGHT.into(),
            dark: KRATOS_DARK.into(),
            glass: Glass::default(),
        }
    }
}

impl ThemeChoice {
    pub(crate) fn appearance(&self, system: Appearance) -> Appearance {
        match self.mode {
            Mode::System => system,
            Mode::Light => Appearance::Light,
            Mode::Dark => Appearance::Dark,
        }
    }

    pub(crate) fn name(&self, appearance: Appearance) -> &SharedString {
        match appearance {
            Appearance::Light => &self.light,
            Appearance::Dark => &self.dark,
        }
    }

    pub(crate) fn choose(&mut self, theme: &Theme) {
        match theme.palette.appearance {
            Appearance::Light => self.light = theme.name.clone(),
            Appearance::Dark => self.dark = theme.name.clone(),
        }
    }
}

const KRATOS_DARK: &str = "Kratos Dark";
const KRATOS_LIGHT: &str = "Kratos Light";

pub(crate) fn all() -> Vec<Theme> {
    let mut themes = built_in();
    for theme in vs_code().into_iter().chain(zed_themes()) {
        match themes.iter_mut().find(|known| known.name == theme.name) {
            Some(known) if known.source == Source::Popular => *known = theme,
            Some(_) => {}
            None => themes.push(theme),
        }
    }
    themes.sort_by_cached_key(|theme| (theme.source, theme.name.to_lowercase()));
    themes
}

pub(crate) fn find<'a>(themes: &'a [Theme], name: &str, appearance: Appearance) -> &'a Theme {
    let fallback = match appearance {
        Appearance::Light => KRATOS_LIGHT,
        Appearance::Dark => KRATOS_DARK,
    };
    let of = |wanted: &str| {
        themes
            .iter()
            .find(|theme| theme.name == wanted && theme.palette.appearance == appearance)
    };
    of(name).or_else(|| of(fallback)).unwrap_or(&themes[0])
}

fn popular(
    name: &'static str,
    appearance: Appearance,
    colors: [u32; 5],
    tokens: [u32; 12],
    ansi: [u32; 16],
) -> Theme {
    let [background, panel, text, accent, plain] = colors.map(hex);
    let palette = Palette::new(appearance, background, panel, text, accent);
    let code = CodePalette {
        plain: plain.into(),
        surface: background.into(),
        line_number: palette.text_faint.into(),
        tokens: Token::ALL.map(|(token, _)| Paint {
            color: hex(tokens[token as usize]).into(),
            italic: matches!(token, Token::Comment | Token::SelfValue),
        }),
        ansi: ansi.map(|value| hex(value).into()),
    };
    Theme {
        name: name.into(),
        source: Source::Popular,
        palette,
        code,
    }
}

pub(crate) fn built_in() -> Vec<Theme> {
    use Appearance::{Dark, Light};
    vec![
        Theme {
            name: KRATOS_DARK.into(),
            source: Source::Kratos,
            palette: Palette::KRATOS_DARK,
            code: CodePalette::for_appearance(Dark),
        },
        Theme {
            name: KRATOS_LIGHT.into(),
            source: Source::Kratos,
            palette: Palette::KRATOS_LIGHT,
            code: CodePalette::for_appearance(Light),
        },
        popular(
            "One Dark Pro",
            Dark,
            [0x282C34, 0x21252B, 0xABB2BF, 0x61AFEF, 0xABB2BF],
            [
                0xC678DD, 0xE5C07B, 0x61AFEF, 0x98C379, 0xD19A66, 0x7F848E, 0xABB2BF, 0xABB2BF,
                0xE06C75, 0xE5C07B, 0xD19A66, 0xD19A66,
            ],
            [
                0x3F4451, 0xE05561, 0x8CC265, 0xD18F52, 0x4AA5F0, 0xC162DE, 0x42B3C2, 0xD7DAE0,
                0x4F5666, 0xFF616E, 0xA5E075, 0xF0A45D, 0x4DC4FF, 0xDE73FF, 0x4CD1E0, 0xE6E6E6,
            ],
        ),
        popular(
            "Tokyo Night",
            Dark,
            [0x1A1B26, 0x16161E, 0xA9B1D6, 0x7AA2F7, 0xA9B1D6],
            [
                0xBB9AF7, 0x0DB9D7, 0x7AA2F7, 0x9ECE6A, 0xFF9E64, 0x51597D, 0x89DDFF, 0x89DDFF,
                0x7DCFFF, 0xF7768E, 0xFF9E64, 0xFF9E64,
            ],
            [
                0x363B54, 0xF7768E, 0x73DACA, 0xE0AF68, 0x7AA2F7, 0xBB9AF7, 0x7DCFFF, 0x787C99,
                0x363B54, 0xF7768E, 0x73DACA, 0xE0AF68, 0x7AA2F7, 0xBB9AF7, 0x7DCFFF, 0xACB0D0,
            ],
        ),
        popular(
            "Catppuccin Mocha",
            Dark,
            [0x1E1E2E, 0x181825, 0xCDD6F4, 0xCBA6F7, 0xCDD6F4],
            [
                0xCBA6F7, 0xF9E2AF, 0x89B4FA, 0xA6E3A1, 0xFAB387, 0x9399B2, 0x94E2D5, 0x9399B2,
                0x94E2D5, 0xF38BA8, 0xFAB387, 0xFAB387,
            ],
            [
                0x45475A, 0xF38BA8, 0xA6E3A1, 0xF9E2AF, 0x89B4FA, 0xF5C2E7, 0x94E2D5, 0xA6ADC8,
                0x585B70, 0xF37799, 0x89D88B, 0xEBD391, 0x74A8FC, 0xF2AEDE, 0x6BD7CA, 0xBAC2DE,
            ],
        ),
        popular(
            "GitHub Dark",
            Dark,
            [0x0D1117, 0x010409, 0xE6EDF3, 0x2F81F7, 0xE6EDF3],
            [
                0xFF7B72, 0xFFA657, 0xD2A8FF, 0xA5D6FF, 0x79C0FF, 0x8B949E, 0xFF7B72, 0xE6EDF3,
                0x79C0FF, 0x79C0FF, 0x79C0FF, 0x79C0FF,
            ],
            [
                0x484F58, 0xFF7B72, 0x3FB950, 0xD29922, 0x58A6FF, 0xBC8CFF, 0x39C5CF, 0xB1BAC4,
                0x6E7681, 0xFFA198, 0x56D364, 0xE3B341, 0x79C0FF, 0xD2A8FF, 0x56D4DD, 0xFFFFFF,
            ],
        ),
        popular(
            "Dracula",
            Dark,
            [0x282A36, 0x21222C, 0xF8F8F2, 0xBD93F9, 0xF8F8F2],
            [
                0xFF79C6, 0x8BE9FD, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0x6272A4, 0xFF79C6, 0xF8F8F2,
                0xF8F8F2, 0xBD93F9, 0xBD93F9, 0xBD93F9,
            ],
            [
                0x21222C, 0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD, 0xF8F8F2,
                0x6272A4, 0xFF6E6E, 0x69FF94, 0xFFFFA5, 0xD6ACFF, 0xFF92DF, 0xA4FFFF, 0xFFFFFF,
            ],
        ),
        popular(
            "Nord",
            Dark,
            [0x2E3440, 0x3B4252, 0xD8DEE9, 0x88C0D0, 0xD8DEE9],
            [
                0x81A1C1, 0x8FBCBB, 0x88C0D0, 0xA3BE8C, 0xB48EAD, 0x616E88, 0x81A1C1, 0xECEFF4,
                0x8FBCBB, 0x81A1C1, 0x8FBCBB, 0x81A1C1,
            ],
            [
                0x3B4252, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x88C0D0, 0xE5E9F0,
                0x4C566A, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x8FBCBB, 0xECEFF4,
            ],
        ),
        popular(
            "GitHub Light",
            Light,
            [0xFFFFFF, 0xF6F8FA, 0x1F2328, 0x0969DA, 0x1F2328],
            [
                0xCF222E, 0x953800, 0x8250DF, 0x0A3069, 0x0550AE, 0x6E7781, 0xCF222E, 0x1F2328,
                0x0550AE, 0x0550AE, 0x0550AE, 0x0550AE,
            ],
            [
                0x24292F, 0xCF222E, 0x116329, 0x4D2D00, 0x0969DA, 0x8250DF, 0x1B7C83, 0x6E7781,
                0x57606A, 0xA40E26, 0x1A7F37, 0x633C01, 0x218BFF, 0xA475F9, 0x3192AA, 0x8C959F,
            ],
        ),
        popular(
            "Catppuccin Latte",
            Light,
            [0xEFF1F5, 0xE6E9EF, 0x4C4F69, 0x8839EF, 0x4C4F69],
            [
                0x8839EF, 0xDF8E1D, 0x1E66F5, 0x40A02B, 0xFE640B, 0x7C7F93, 0x179299, 0x7C7F93,
                0x179299, 0xD20F39, 0xFE640B, 0xFE640B,
            ],
            [
                0x5C5F77, 0xD20F39, 0x40A02B, 0xDF8E1D, 0x1E66F5, 0xEA76CB, 0x179299, 0xACB0BE,
                0x6C6F85, 0xDE293E, 0x49AF3D, 0xEEA02D, 0x456EFF, 0xFE85D8, 0x2D9FA8, 0xBCC0CC,
            ],
        ),
        popular(
            "One Light",
            Light,
            [0xFAFAFA, 0xF0F0F0, 0x383A42, 0x4078F2, 0x383A42],
            [
                0xA626A4, 0xC18401, 0x4078F2, 0x50A14F, 0x986801, 0xA0A1A7, 0x383A42, 0x383A42,
                0xE45649, 0xE45649, 0x986801, 0x986801,
            ],
            [
                0x383A42, 0xE45649, 0x50A14F, 0xC18401, 0x4078F2, 0xA626A4, 0x0184BC, 0xA0A1A7,
                0x696C77, 0xE45649, 0x50A14F, 0xC18401, 0x4078F2, 0xA626A4, 0x0184BC, 0xFAFAFA,
            ],
        ),
        popular(
            "Solarized Light",
            Light,
            [0xFDF6E3, 0xEEE8D5, 0x586E75, 0x268BD2, 0x657B83],
            [
                0x859900, 0xCB4B16, 0x268BD2, 0x2AA198, 0xD33682, 0x93A1A1, 0x859900, 0x657B83,
                0x93A1A1, 0x268BD2, 0xB58900, 0xB58900,
            ],
            [
                0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
                0x002B36, 0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
            ],
        ),
    ]
}

fn vs_code_extension_folders() -> Vec<PathBuf> {
    let Some(home) = env::home_dir() else {
        return Vec::new();
    };
    [".vscode", ".vscode-insiders", ".cursor", ".windsurf"]
        .iter()
        .map(|editor| home.join(editor).join("extensions"))
        .collect()
}

fn vs_code() -> Vec<Theme> {
    vs_code_extension_folders()
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .flat_map(|extension| extension_themes(&extension.path()))
        .collect()
}

fn extension_themes(extension: &Path) -> Vec<Theme> {
    let Some(manifest) = zed::read_jsonc(&extension.join("package.json")) else {
        return Vec::new();
    };
    let Some(entries) = manifest
        .get("contributes")
        .and_then(|contributes| contributes.get("themes"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| vs_code_theme(extension, entry))
        .collect()
}

fn vs_code_theme(extension: &Path, entry: &Value) -> Option<Theme> {
    let name = ["label", "id"]
        .iter()
        .filter_map(|key| entry.get(*key)?.as_str())
        .find(|name| !name.starts_with('%'))?;
    let appearance = match entry.get("uiTheme").and_then(Value::as_str) {
        Some("vs" | "hc-light") => Appearance::Light,
        _ => Appearance::Dark,
    };
    let (colors, rules) = vs_code_colors(&extension.join(entry.get("path")?.as_str()?), 0)?;
    let palette = palette_from(appearance, &colors, VS_CODE_KEYS)?;
    Some(Theme {
        name: name.to_owned().into(),
        source: Source::VsCode,
        code: vs_code_palette(palette, &colors, &rules),
        palette,
    })
}

fn vs_code_colors(path: &Path, depth: usize) -> Option<(Map<String, Value>, Vec<Value>)> {
    const MOST_INCLUDES: usize = 4;
    let file = zed::read_jsonc(path)?;
    let (mut colors, mut rules) = file
        .get("include")
        .and_then(Value::as_str)
        .filter(|_| depth < MOST_INCLUDES)
        .and_then(|include| vs_code_colors(&path.parent()?.join(include), depth + 1))
        .unwrap_or_default();
    if let Some(own) = file.get("colors").and_then(Value::as_object) {
        colors.extend(own.clone());
    }
    if let Some(own) = file.get("tokenColors").and_then(Value::as_array) {
        rules.extend_from_slice(own);
    }
    Some((colors, rules))
}

fn vs_code_palette(palette: Palette, colors: &Map<String, Value>, rules: &[Value]) -> CodePalette {
    let color = |key: &str| colors.get(key).and_then(zed::color);
    let mut code = CodePalette {
        surface: palette.background.into(),
        plain: color("editor.foreground").unwrap_or_else(|| palette.text.into()),
        line_number: color("editorLineNumber.foreground")
            .unwrap_or_else(|| palette.text_faint.into()),
        ..CodePalette::for_appearance(palette.appearance)
    };
    let names = [
        "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
    ];
    for (index, paint) in code.ansi.iter_mut().enumerate() {
        let bright = if index >= names.len() { "Bright" } else { "" };
        if let Some(value) = color(&format!(
            "terminal.ansi{bright}{}",
            names[index % names.len()]
        )) {
            *paint = value;
        }
    }
    let mut exact = [false; 12];
    for rule in rules {
        apply_rule(&mut code, &mut exact, rule);
    }
    code
}

fn apply_rule(code: &mut CodePalette, exact: &mut [bool; 12], rule: &Value) {
    let scope = &rule["scope"];
    let scopes = scope.as_str().into_iter().chain(
        scope
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str),
    );
    let settings = &rule["settings"];
    let foreground = zed::color(&settings["foreground"]);
    let style = settings["fontStyle"].as_str();
    for (token, direct) in scopes.flat_map(|s| s.split(',')).filter_map(textmate_token) {
        let index = token as usize;
        if exact[index] && !direct {
            continue;
        }
        let paint = &mut code.tokens[index];
        if let Some(color) = foreground {
            exact[index] = direct;
            paint.color = color;
        }
        if let Some(style) = style {
            paint.italic = style.split_whitespace().any(|word| word == "italic");
        }
    }
}

fn textmate_token(scope: &str) -> Option<(Token, bool)> {
    const SCOPES: [(&str, Token); 16] = [
        ("keyword.operator", Token::Operator),
        ("keyword", Token::Keyword),
        ("storage", Token::Keyword),
        ("entity.name.type", Token::Type),
        ("support.type", Token::Type),
        ("entity.name.function", Token::Function),
        ("string", Token::String),
        ("constant.numeric", Token::Number),
        ("comment", Token::Comment),
        ("punctuation", Token::Punctuation),
        ("variable.other.property", Token::Property),
        ("entity.other.attribute-name", Token::Property),
        ("variable.language", Token::SelfValue),
        ("constant.language.boolean", Token::Boolean),
        ("constant.language", Token::Boolean),
        ("constant", Token::Constant),
    ];
    let scope = scope.trim();
    SCOPES.into_iter().find_map(|(prefix, token)| {
        let suffix = scope.strip_prefix(prefix)?;
        (suffix.is_empty() || suffix.starts_with('.')).then_some((token, suffix.is_empty()))
    })
}

fn zed_themes() -> Vec<Theme> {
    let Some(dirs) = zed::Dirs::find() else {
        return Vec::new();
    };
    let settings = zed::settings().unwrap_or_default();
    zed::theme_entries(&dirs)
        .filter_map(|entry| zed_theme(&entry, &settings))
        .collect()
}

fn zed_theme(entry: &Value, settings: &Value) -> Option<Theme> {
    let appearance = zed::theme_appearance(entry)?;
    let name = entry.get("name")?.as_str()?;
    let style = entry.get("style")?;
    let palette = palette_from(appearance, style.as_object()?, ZED_KEYS)?;
    Some(Theme {
        name: name.to_owned().into(),
        code: zed::code_palette(style, palette, settings, name),
        source: Source::Zed,
        palette,
    })
}

struct Keys {
    background: &'static [&'static str],
    panel: &'static [&'static str],
    text: &'static [&'static str],
    accent: &'static [&'static str],
}

const VS_CODE_KEYS: Keys = Keys {
    background: &["editor.background"],
    panel: &["sideBar.background", "editor.background"],
    text: &["foreground", "editor.foreground", "sideBar.foreground"],
    accent: &[
        "focusBorder",
        "button.background",
        "textLink.foreground",
        "activityBarBadge.background",
    ],
};

const ZED_KEYS: Keys = Keys {
    background: &["background", "editor.background"],
    panel: &["panel.background", "surface.background", "background"],
    text: &["text", "editor.foreground"],
    accent: &["text.accent", "border.focused", "icon.accent"],
};

fn palette_from(
    appearance: Appearance,
    colors: &Map<String, Value>,
    keys: Keys,
) -> Option<Palette> {
    const LEAST_ALPHA: f32 = 0.5;
    let background = zed::pick_rgba(colors, keys.background, LEAST_ALPHA)?;
    let text = zed::pick_rgba(colors, keys.text, LEAST_ALPHA)?;
    Some(Palette::new(
        appearance,
        background,
        zed::pick_rgba(colors, keys.panel, LEAST_ALPHA).unwrap_or(background),
        text,
        zed::pick_rgba(colors, keys.accent, LEAST_ALPHA).unwrap_or(text),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("has a folder")).expect("folder made");
        fs::write(path, text).expect("written");
    }

    #[test]
    fn a_vs_code_theme_takes_its_colors_through_its_includes() {
        let folder = tempfile::tempdir().expect("temp folder");
        let extension = folder.path().join("night.theme-1.0.0");
        write(
            &extension.join("package.json"),
            r#"{ "contributes": { "themes": [
                { "label": "Night", "uiTheme": "vs-dark", "path": "./themes/night.json" },
                { "label": "%localized%", "uiTheme": "vs", "path": "./themes/missing.json" }
            ] } }"#,
        );
        write(
            &extension.join("themes/base.json"),
            r##"{ "colors": { "editor.background": "#101010aa", "foreground": "#eeeeee", "editor.foreground": "#cccccc", "terminal.ansiBrightBlue": "#7777ff" },
            "tokenColors": [{ "scope": ["storage", "entity.name.type"], "settings": { "foreground": "#ffffff" } }] }"##,
        );
        write(
            &extension.join("themes/night.json"),
            r##"{
                "tokenColors": [
                    { "scope": "keyword, variable.language", "settings": { "foreground": "#aabbcc", "fontStyle": "bold italic" } },
                    { "scope": "keyword.operator", "settings": { "foreground": "#ddccbb" } },
                    { "scope": "keyword.operator.rust, comment.line", "settings": { "foreground": "#998877" } }
                ],
                "include": "./base.json",
                "colors": { "sideBar.background": "#202020", "focusBorder": "#ffffff1a", "button.background": "#3366ff" },
            }"##,
        );
        let themes = extension_themes(&extension);
        assert_eq!(themes.len(), 1, "the theme without a file is left out");
        let night = &themes[0];
        assert_eq!(night.name, "Night");
        assert_eq!(night.palette.appearance, Appearance::Dark);
        assert_eq!(night.palette.background, hex(0x101010), "from the include");
        assert_eq!(night.palette.panel, hex(0x202020));
        let code = night.code;
        assert_eq!(code.surface, hex(0x101010).into());
        assert_eq!(code.plain, hex(0xCCCCCC).into());
        assert_eq!(code.ansi[12], hex(0x7777FF).into());
        assert_eq!(
            code.tokens[Token::Type as usize].color,
            hex(0xFFFFFF).into()
        );
        assert_eq!(
            code.tokens[Token::Operator as usize].color,
            hex(0xDDCCBB).into()
        );
        for token in [Token::Keyword, Token::SelfValue] {
            assert_eq!(
                code.tokens[token as usize],
                Paint {
                    color: hex(0xAABBCC).into(),
                    italic: true
                }
            );
        }
        assert_eq!(
            code.tokens[Token::Comment as usize].color,
            hex(0x998877).into()
        );
        let string = Token::String as usize;
        assert_eq!(
            code.tokens[string],
            CodePalette::for_appearance(Appearance::Dark).tokens[string]
        );
        assert_eq!(
            night.palette.accent,
            hex(0x3366FF),
            "the faint focus border is passed over"
        );
    }

    #[test]
    fn popular_themes_have_distinct_solid_code_palettes() {
        let themes = built_in();
        let popular: Vec<_> = themes
            .iter()
            .filter(|theme| theme.source == Source::Popular)
            .collect();
        assert_eq!(popular.len(), 10);
        for (index, theme) in popular.iter().enumerate() {
            assert_eq!(theme.code.surface, theme.palette.background.into());
            assert_eq!(theme.code.plain.a, 1.);
            assert!(theme.code.tokens[Token::Comment as usize].italic);
            assert!(theme.code.tokens[Token::SelfValue as usize].italic);
            assert!(
                popular[..index]
                    .iter()
                    .all(|other| other.code.tokens != theme.code.tokens)
            );
        }
    }

    #[test]
    fn a_zed_theme_reads_its_appearance_and_style() {
        let entry = serde_json::json!({
            "name": "Day", "appearance": "light",
            "style": { "background": "#fafafa", "text": "#111111", "text.accent": "#0969da",
                "editor.background": "#eeeeee", "syntax": { "keyword": { "color": "#993311" } } }
        });
        let theme = zed_theme(&entry, &Value::Null).expect("a theme");
        assert_eq!(theme.palette.appearance, Appearance::Light);
        assert_eq!(theme.code.surface, hex(0xEEEEEE).into());
        assert_eq!(
            theme.code.tokens[Token::Keyword as usize].color,
            hex(0x993311).into()
        );
        assert_eq!(
            theme.palette.panel,
            hex(0xFAFAFA),
            "no panel color falls back to the background"
        );
        assert_eq!(theme.palette.accent, hex(0x0969DA));
    }

    #[test]
    fn a_missing_or_mismatched_theme_falls_back_to_kratos() {
        let themes = built_in();
        assert_eq!(find(&themes, "Gone", Appearance::Dark).name, KRATOS_DARK);
        assert_eq!(
            find(&themes, "GitHub Light", Appearance::Dark).name,
            KRATOS_DARK,
            "a light theme is never used in dark mode"
        );
        assert_eq!(
            find(&themes, "GitHub Light", Appearance::Light).name,
            "GitHub Light"
        );
    }

    #[test]
    fn system_mode_follows_the_system_and_the_others_do_not() {
        let mut choice = ThemeChoice {
            mode: Mode::System,
            ..ThemeChoice::default()
        };
        assert_eq!(choice.appearance(Appearance::Light), Appearance::Light);
        choice.mode = Mode::Dark;
        assert_eq!(choice.appearance(Appearance::Light), Appearance::Dark);
    }
}
