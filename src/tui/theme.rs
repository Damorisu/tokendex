//! Colours: dark-mode steps of a CVD-validated categorical palette for tool
//! identity, a single-hue blue ramp for magnitude, neutral inks for all text.

use ratatui::style::{Color, Modifier, Style};

const fn rgb(h: u32) -> Color {
    Color::Rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

/// Claude = orange, Codex = blue, agy = aqua (all-pairs CVD ΔE ≥ 12.8 on #191919).
pub const TOOL: [Color; 3] = [rgb(0xe76624), rgb(0x338ced), rgb(0x00a888)];
pub const INK2: Color = rgb(0x9c9c9c);
pub const AXIS: Color = rgb(0x474747);
pub const GRID: Color = rgb(0x303030);
pub const TRACK: Color = rgb(0x2a2a2a);
pub const HEADER_BG: Color = rgb(0x262626);
pub const SELECT_BG: Color = rgb(0x363636);
pub const WARNING: Color = rgb(0xfbb315);
pub const CRITICAL: Color = rgb(0xdc3c3d);
pub const KEY_BG: Color = rgb(0x9c9c9c);
pub const KEY_FG: Color = rgb(0x0b0b0b);
/// Sequential blue stepped for a dark surface: near-zero recedes, high is bright.
pub const HEAT: [Color; 6] = [
    rgb(0x242424),
    rgb(0x0f4a96),
    rgb(0x1b64be),
    rgb(0x257de0),
    rgb(0x519ced),
    rgb(0x9dc8f7),
];

pub const LEFT: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
pub const LOWER: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

pub fn dim() -> Style {
    Style::new().fg(INK2)
}
pub fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}
pub fn tool(i: usize) -> Style {
    Style::new().fg(TOOL[i])
}
