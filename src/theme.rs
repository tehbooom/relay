use crate::config::{ThemeConfig, ThemePreset};
use ratatui::style::Color;
use std::io::{self, IsTerminal, Read, Write};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub border: Color,
    pub title: Color,
    pub header: Color,
    pub text: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub pr: Color,
    pub pr_draft: Color,
    pub issue: Color,
    pub good: Color,
    pub warning: Color,
    pub danger: Color,
    pub info: Color,
    pub muted: Color,
    pub my_turn: Color,
    pub detail_label: Color,
    pub help_key: Color,
    pub help_text: Color,
}

impl Default for ResolvedTheme {
    fn default() -> Self {
        preset_terminal()
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

fn preset_terminal() -> ResolvedTheme {
    ResolvedTheme {
        border: Color::DarkGray,
        title: Color::Cyan,
        header: Color::White,
        text: Color::Reset,
        selection_bg: Color::DarkGray,
        selection_fg: Color::Reset,
        pr: Color::Cyan,
        pr_draft: Color::Gray,
        issue: Color::Magenta,
        good: Color::Green,
        warning: Color::Yellow,
        danger: Color::Red,
        info: Color::Blue,
        muted: Color::DarkGray,
        my_turn: Color::LightGreen,
        detail_label: Color::Cyan,
        help_key: Color::Yellow,
        help_text: Color::Gray,
    }
}

fn preset_catppuccin() -> ResolvedTheme {
    ResolvedTheme {
        border: rgb(88, 91, 112),
        title: rgb(137, 180, 250),
        header: rgb(205, 214, 244),
        text: rgb(205, 214, 244),
        selection_bg: rgb(69, 71, 90),
        selection_fg: rgb(205, 214, 244),
        pr: rgb(137, 180, 250),
        pr_draft: rgb(108, 112, 134),
        issue: rgb(245, 194, 231),
        good: rgb(166, 227, 161),
        warning: rgb(249, 226, 175),
        danger: rgb(243, 139, 168),
        info: rgb(137, 180, 250),
        muted: rgb(108, 112, 134),
        my_turn: rgb(166, 227, 161),
        detail_label: rgb(148, 226, 213),
        help_key: rgb(249, 226, 175),
        help_text: rgb(108, 112, 134),
    }
}

fn preset_tokyo_night() -> ResolvedTheme {
    ResolvedTheme {
        border: rgb(65, 72, 104),
        title: rgb(122, 162, 247),
        header: rgb(192, 202, 245),
        text: rgb(192, 202, 245),
        selection_bg: rgb(41, 46, 66),
        selection_fg: rgb(192, 202, 245),
        pr: rgb(122, 162, 247),
        pr_draft: rgb(86, 95, 137),
        issue: rgb(187, 154, 247),
        good: rgb(158, 206, 106),
        warning: rgb(224, 175, 104),
        danger: rgb(247, 118, 142),
        info: rgb(125, 207, 255),
        muted: rgb(86, 95, 137),
        my_turn: rgb(158, 206, 106),
        detail_label: rgb(115, 218, 202),
        help_key: rgb(224, 175, 104),
        help_text: rgb(86, 95, 137),
    }
}

fn preset_gruvbox() -> ResolvedTheme {
    ResolvedTheme {
        border: rgb(146, 131, 104),
        title: rgb(131, 165, 152),
        header: rgb(251, 241, 199),
        text: rgb(235, 219, 178),
        selection_bg: rgb(60, 56, 54),
        selection_fg: rgb(251, 241, 199),
        pr: rgb(131, 165, 152),
        pr_draft: rgb(146, 131, 104),
        issue: rgb(211, 134, 155),
        good: rgb(184, 187, 38),
        warning: rgb(250, 189, 47),
        danger: rgb(251, 73, 52),
        info: rgb(104, 157, 106),
        muted: rgb(146, 131, 104),
        my_turn: rgb(184, 187, 38),
        detail_label: rgb(142, 192, 124),
        help_key: rgb(250, 189, 47),
        help_text: rgb(146, 131, 104),
    }
}

fn preset_nord() -> ResolvedTheme {
    ResolvedTheme {
        border: rgb(76, 86, 106),
        title: rgb(136, 192, 208),
        header: rgb(236, 239, 244),
        text: rgb(216, 222, 233),
        selection_bg: rgb(59, 66, 82),
        selection_fg: rgb(236, 239, 244),
        pr: rgb(136, 192, 208),
        pr_draft: rgb(76, 86, 106),
        issue: rgb(180, 142, 173),
        good: rgb(163, 190, 140),
        warning: rgb(235, 203, 139),
        danger: rgb(191, 97, 106),
        info: rgb(129, 161, 193),
        muted: rgb(76, 86, 106),
        my_turn: rgb(163, 190, 140),
        detail_label: rgb(143, 188, 187),
        help_key: rgb(235, 203, 139),
        help_text: rgb(76, 86, 106),
    }
}

fn preset_dracula() -> ResolvedTheme {
    ResolvedTheme {
        border: rgb(98, 114, 164),
        title: rgb(139, 233, 253),
        header: rgb(248, 248, 242),
        text: rgb(248, 248, 242),
        selection_bg: rgb(68, 71, 90),
        selection_fg: rgb(248, 248, 242),
        pr: rgb(139, 233, 253),
        pr_draft: rgb(98, 114, 164),
        issue: rgb(255, 121, 198),
        good: rgb(80, 250, 123),
        warning: rgb(255, 184, 108),
        danger: rgb(255, 85, 85),
        info: rgb(189, 147, 249),
        muted: rgb(98, 114, 164),
        my_turn: rgb(80, 250, 123),
        detail_label: rgb(139, 233, 253),
        help_key: rgb(255, 184, 108),
        help_text: rgb(98, 114, 164),
    }
}

fn base_for_preset(preset: ThemePreset) -> ResolvedTheme {
    match preset {
        ThemePreset::Terminal => preset_terminal(),
        ThemePreset::Catppuccin => preset_catppuccin(),
        ThemePreset::TokyoNight => preset_tokyo_night(),
        ThemePreset::Gruvbox => preset_gruvbox(),
        ThemePreset::Nord => preset_nord(),
        ThemePreset::Dracula => preset_dracula(),
    }
}

fn apply_opt(slot: &mut Color, spec: &Option<String>, field: &str) -> anyhow::Result<()> {
    if let Some(s) = spec {
        *slot = parse_color(s)
            .map_err(|e| anyhow::anyhow!("invalid theme color for {field} ({s:?}): {e}"))?;
    }
    Ok(())
}

impl ResolvedTheme {
    pub fn from_config(cfg: &ThemeConfig) -> anyhow::Result<Self> {
        let mut theme = base_for_preset(cfg.preset);
        apply_opt(&mut theme.border, &cfg.border, "border")?;
        apply_opt(&mut theme.title, &cfg.title, "title")?;
        apply_opt(&mut theme.header, &cfg.header, "header")?;
        apply_opt(&mut theme.text, &cfg.text, "text")?;
        apply_opt(&mut theme.selection_bg, &cfg.selection_bg, "selection_bg")?;
        apply_opt(&mut theme.selection_fg, &cfg.selection_fg, "selection_fg")?;
        apply_opt(&mut theme.pr, &cfg.pr, "pr")?;
        apply_opt(&mut theme.pr_draft, &cfg.pr_draft, "pr_draft")?;
        apply_opt(&mut theme.issue, &cfg.issue, "issue")?;
        apply_opt(&mut theme.good, &cfg.good, "good")?;
        apply_opt(&mut theme.warning, &cfg.warning, "warning")?;
        apply_opt(&mut theme.danger, &cfg.danger, "danger")?;
        apply_opt(&mut theme.info, &cfg.info, "info")?;
        apply_opt(&mut theme.muted, &cfg.muted, "muted")?;
        apply_opt(&mut theme.my_turn, &cfg.my_turn, "my_turn")?;
        apply_opt(&mut theme.detail_label, &cfg.detail_label, "detail_label")?;
        apply_opt(&mut theme.help_key, &cfg.help_key, "help_key")?;
        apply_opt(&mut theme.help_text, &cfg.help_text, "help_text")?;
        Ok(theme)
    }
}

pub fn parse_color(spec: &str) -> anyhow::Result<Color> {
    let spec = spec.trim();
    if spec.is_empty() {
        anyhow::bail!("empty color spec");
    }

    let lower = spec.to_ascii_lowercase();

    if lower == "reset" || lower == "default" {
        return Ok(Color::Reset);
    }

    if let Some(rest) = lower
        .strip_prefix("ansi:")
        .or_else(|| lower.strip_prefix("indexed:"))
    {
        let idx: u8 = rest
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid 256-color index: {spec}"))?;
        return Ok(Color::Indexed(idx));
    }

    let hex = lower.strip_prefix('#').unwrap_or(&lower);
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..2], 16)?;
        let g = u8::from_str_radix(&hex[2..4], 16)?;
        let b = u8::from_str_radix(&hex[4..6], 16)?;
        return Ok(Color::Rgb(r, g, b));
    }

    match lower.as_str() {
        "black" => Ok(Color::Black),
        "red" => Ok(Color::Red),
        "green" => Ok(Color::Green),
        "yellow" => Ok(Color::Yellow),
        "blue" => Ok(Color::Blue),
        "magenta" => Ok(Color::Magenta),
        "cyan" => Ok(Color::Cyan),
        "gray" | "grey" => Ok(Color::Gray),
        "dark_gray" | "dark_grey" | "bright_black" => Ok(Color::DarkGray),
        "light_red" | "bright_red" => Ok(Color::LightRed),
        "light_green" | "bright_green" => Ok(Color::LightGreen),
        "light_yellow" | "bright_yellow" => Ok(Color::LightYellow),
        "light_blue" | "bright_blue" => Ok(Color::LightBlue),
        "light_magenta" | "bright_magenta" => Ok(Color::LightMagenta),
        "light_cyan" | "bright_cyan" => Ok(Color::LightCyan),
        "white" | "bright_white" => Ok(Color::White),
        _ => anyhow::bail!("unknown color: {spec}"),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalPalette {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub ansi: [Option<String>; 16],
}

fn osc_component_to_byte(component: &str) -> Option<u8> {
    let c = component.trim();
    if c.is_empty() {
        return None;
    }
    let value = u16::from_str_radix(c, 16).ok()?;
    match c.len() {
        1 | 2 => Some(value as u8),
        3 | 4 => Some(((value as u32 * 255 + 32_767) / 65_535) as u8),
        _ => None,
    }
}

fn parse_rgb_spec(spec: &str) -> Option<String> {
    let spec = spec.trim();
    let rest = spec.strip_prefix("rgb:")?;
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() != 3 {
        return None;
    }
    let r = osc_component_to_byte(parts[0])?;
    let g = osc_component_to_byte(parts[1])?;
    let b = osc_component_to_byte(parts[2])?;
    Some(format!("#{:02x}{:02x}{:02x}", r, g, b))
}

fn apply_osc_body(body: &str, palette: &mut TerminalPalette) {
    let parts: Vec<&str> = body.split(';').collect();
    if parts.is_empty() {
        return;
    }
    match parts[0].trim() {
        "10" if parts.len() >= 2 => {
            let value = parts[1..].join(";");
            palette.foreground = parse_rgb_spec(&value);
        }
        "11" if parts.len() >= 2 => {
            let value = parts[1..].join(";");
            palette.background = parse_rgb_spec(&value);
        }
        "4" if parts.len() >= 3 => {
            if let Ok(idx) = parts[1].trim().parse::<usize>() {
                if idx < 16 {
                    let value = parts[2..].join(";");
                    palette.ansi[idx] = parse_rgb_spec(&value);
                }
            }
        }
        _ => {}
    }
}

/// Parse OSC 10/11/4;n color query responses from raw terminal input.
pub fn parse_osc_rgb_responses(raw: &str) -> TerminalPalette {
    let mut palette = TerminalPalette::default();
    let mut i = 0;
    let bytes = raw.as_bytes();

    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b']' {
            let start = i + 2;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    break;
                }
                if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                    break;
                }
                j += 1;
            }
            if let Ok(body) = std::str::from_utf8(&bytes[start..j]) {
                apply_osc_body(body, &mut palette);
            }
            i = j + 1;
            if i < bytes.len() && bytes[i - 1] == 0x1b {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b']' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    break;
                }
                if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                    break;
                }
                j += 1;
            }
            if let Ok(body) = std::str::from_utf8(&bytes[start..j]) {
                apply_osc_body(body, &mut palette);
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }

    palette
}

fn pick_hex(palette: &TerminalPalette, idx: usize) -> Option<String> {
    palette.ansi.get(idx).and_then(|c| c.clone())
}

pub fn format_detected_theme_toml(palette: &TerminalPalette) -> String {
    let text = palette
        .foreground
        .as_deref()
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"reset\"".to_string());
    let selection_bg = pick_hex(palette, 8)
        .or_else(|| pick_hex(palette, 0))
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"dark_gray\"".to_string());

    let border = pick_hex(palette, 8)
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"dark_gray\"".to_string());
    let muted = border.clone();
    let good = pick_hex(palette, 2)
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"green\"".to_string());
    let warning = pick_hex(palette, 3)
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"yellow\"".to_string());
    let danger = pick_hex(palette, 1)
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"red\"".to_string());
    let pr = pick_hex(palette, 6)
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"cyan\"".to_string());
    let info = pr.clone();
    let issue = pick_hex(palette, 5)
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| "\"magenta\"".to_string());
    let my_turn = pick_hex(palette, 10).or_else(|| pick_hex(palette, 2));
    let my_turn = my_turn
        .map(|s| format!("\"{s}\""))
        .unwrap_or_else(|| good.clone());

    format!(
        r#"# Detected terminal colors — paste into config.toml and tweak.
[theme]
preset = "terminal"
text = {text}
selection_bg = {selection_bg}
border = {border}
muted = {muted}
good = {good}
warning = {warning}
danger = {danger}
pr = {pr}
info = {info}
issue = {issue}
my_turn = {my_turn}
"#
    )
}

struct RawModeGuard;

impl RawModeGuard {
    fn new() -> anyhow::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

fn write_osc_queries(stdout: &mut impl Write) -> io::Result<()> {
    stdout.write_all(b"\x1b]10;?\x07")?;
    stdout.write_all(b"\x1b]11;?\x07")?;
    for i in 0..16u8 {
        let query = format!("\x1b]4;{i};?\x07");
        stdout.write_all(query.as_bytes())?;
    }
    stdout.flush()
}

fn read_stdin_until_deadline(deadline: Instant) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    while Instant::now() < deadline {
        if crossterm::event::poll(Duration::from_millis(10)).unwrap_or(false) {
            while let Ok(n) = io::stdin().read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    buf
}

/// Best-effort probe of terminal foreground, background, and ANSI 0–15 via OSC.
pub fn query_terminal_colors_toml() -> anyhow::Result<String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Ok(
            "# Terminal color import skipped (stdin/stdout is not a TTY).\n\
             # preset = \"terminal\" already inherits your terminal ANSI palette automatically.\n"
                .to_string(),
        );
    }

    let _guard = match RawModeGuard::new() {
        Ok(g) => g,
        Err(e) => {
            return Ok(format!(
                "# Could not enable raw mode for color probe: {e}\n\
                 # preset = \"terminal\" already inherits your terminal ANSI palette automatically.\n"
            ));
        }
    };

    if write_osc_queries(&mut io::stdout()).is_err() {
        return Ok(
            "# Failed to send OSC color queries.\n\
             # preset = \"terminal\" already inherits your terminal ANSI palette automatically.\n"
                .to_string(),
        );
    }

    let deadline = Instant::now() + PROBE_TIMEOUT;
    let raw = read_stdin_until_deadline(deadline);
    if raw.is_empty() {
        return Ok(
            "# No OSC color response from this terminal (common in CI, pipes, or some emulators).\n\
             # preset = \"terminal\" already inherits your terminal ANSI palette automatically.\n"
                .to_string(),
        );
    }

    let palette = parse_osc_rgb_responses(&String::from_utf8_lossy(&raw));
    if palette.foreground.is_none() && palette.ansi.iter().all(|c| c.is_none()) {
        return Ok(
            "# Terminal did not return parseable OSC colors.\n\
             # preset = \"terminal\" already inherits your terminal ANSI palette automatically.\n"
                .to_string(),
        );
    }

    Ok(format_detected_theme_toml(&palette))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_color_named_and_hex() {
        assert_eq!(parse_color("cyan").unwrap(), Color::Cyan);
        assert_eq!(parse_color("LIGHT_GREEN").unwrap(), Color::LightGreen);
        assert_eq!(parse_color("#ff00aa").unwrap(), Color::Rgb(255, 0, 170));
        assert_eq!(parse_color("ff00aa").unwrap(), Color::Rgb(255, 0, 170));
        assert_eq!(parse_color("ansi:42").unwrap(), Color::Indexed(42));
        assert_eq!(parse_color("reset").unwrap(), Color::Reset);
    }

    #[test]
    fn parse_color_rejects_unknown() {
        assert!(parse_color("not-a-color").is_err());
    }

    #[test]
    fn parse_osc_bel_terminator() {
        let raw = "\x1b]10;rgb:cc/cc/cc\x07\x1b]11;rgb:00/00/11\x07";
        let p = parse_osc_rgb_responses(raw);
        assert_eq!(p.foreground.as_deref(), Some("#cccccc"));
        assert_eq!(p.background.as_deref(), Some("#000011"));
    }

    #[test]
    fn parse_osc_st_terminator() {
        let raw = "\x1b]10;rgb:1e1e/1e1e/2e2e\x1b\\";
        let p = parse_osc_rgb_responses(raw);
        assert_eq!(p.foreground.as_deref(), Some("#1e1e2e"));
    }

    #[test]
    fn parse_osc_4digit_ansi_components() {
        let raw = "\x1b]4;2;rgb:ffff/aaaa/3333\x07";
        let p = parse_osc_rgb_responses(raw);
        assert_eq!(p.ansi[2].as_deref(), Some("#ffaa33"));
    }

    #[test]
    fn parse_osc_two_digit_components() {
        let raw = "\x1b]4;2;rgb:ff/aa/33\x07";
        let p = parse_osc_rgb_responses(raw);
        assert_eq!(p.ansi[2].as_deref(), Some("#ffaa33"));
    }

    #[test]
    fn parse_osc_partial_ansi_only() {
        let raw = "\x1b]4;1;rgb:ff/00/00\x07";
        let p = parse_osc_rgb_responses(raw);
        assert!(p.foreground.is_none());
        assert_eq!(p.ansi[1].as_deref(), Some("#ff0000"));
    }

    #[test]
    fn resolved_theme_from_config_overrides() {
        let cfg = ThemeConfig {
            preset: ThemePreset::Nord,
            good: Some("#50fa7b".to_string()),
            ..Default::default()
        };
        let t = ResolvedTheme::from_config(&cfg).unwrap();
        assert_eq!(t.good, Color::Rgb(80, 250, 123));
        assert_eq!(t.title, preset_nord().title);
    }

    #[test]
    fn default_resolved_uses_terminal_preset() {
        let t = ResolvedTheme::default();
        assert_eq!(t, preset_terminal());
    }
}
