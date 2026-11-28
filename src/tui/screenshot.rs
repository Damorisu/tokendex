//! A terminal-independent SVG of the rendered cells. Graphs use geometric block
//! elements and braille dots so their proportions do not depend on a font.

use ratatui::buffer::{Buffer, Cell};
use ratatui::style::{Color, Modifier};
use std::fmt::Write;
use unicode_width::UnicodeWidthStr;

const CELL_WIDTH: f64 = 9.6;
const CELL_HEIGHT: f64 = 20.0;
const FONT_SIZE: f64 = 16.0;
const BACKGROUND: u32 = 0x191919;
const FOREGROUND: u32 = 0xefefef;

pub(super) fn to_svg(buf: &Buffer) -> String {
    let width = f64::from(buf.area.width) * CELL_WIDTH;
    let height = f64::from(buf.area.height) * CELL_HEIGHT;
    let mut svg = String::new();
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.2}\" height=\"{height:.2}\" viewBox=\"0 0 {width:.2} {height:.2}\">"
    );

    // Paint all backgrounds first, including the cells occupied by wide glyphs.
    // Adjacent equal backgrounds share a rectangle, without changing cell edges.
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let bg = colours(&buf[(buf.area.x + x, buf.area.y + y)]).1;
            let start = x;
            x += 1;
            while x < buf.area.width && colours(&buf[(buf.area.x + x, buf.area.y + y)]).1 == bg {
                x += 1;
            }
            rect(
                &mut svg,
                f64::from(start) * CELL_WIDTH,
                f64::from(y) * CELL_HEIGHT,
                f64::from(x - start) * CELL_WIDTH,
                CELL_HEIGHT,
                bg,
                1.0,
            );
        }
    }

    svg.push_str("<g font-family=\"Menlo, monospace\" font-size=\"16\">\n");
    let mut blocks = Vec::new();
    for y in 0..buf.area.height {
        let mut x = 0;
        while x < buf.area.width {
            let cell = &buf[(buf.area.x + x, buf.area.y + y)];
            let symbol = cell.symbol();
            let cells = symbol.width().max(1).min(usize::from(buf.area.width - x));
            let px = f64::from(x) * CELL_WIDTH;
            let py = f64::from(y) * CELL_HEIGHT;
            let fg = colours(cell).0;
            if !symbol.trim().is_empty() && !cell.modifier.contains(Modifier::HIDDEN) {
                let mut chars = symbol.chars();
                let single = chars.next().filter(|_| chars.next().is_none());
                match single {
                    Some(ch @ '\u{2580}'..='\u{259f}') => block(&mut blocks, ch, x, y, fg),
                    Some(ch @ '\u{2800}'..='\u{28ff}') => braille(&mut svg, ch, px, py, fg),
                    _ => {
                        let weight = if cell.modifier.contains(Modifier::BOLD) {
                            700
                        } else {
                            400
                        };
                        let _ = write!(
                            svg,
                            "<text x=\"{px:.2}\" y=\"{:.2}\" fill=\"#{fg:06x}\" font-weight=\"{weight}\" textLength=\"{:.2}\" lengthAdjust=\"spacingAndGlyphs\">",
                            py + FONT_SIZE,
                            cells as f64 * CELL_WIDTH,
                        );
                        escape_text(&mut svg, symbol);
                        svg.push_str("</text>\n");
                    }
                }
            }
            x += cells as u16;
        }
    }
    paint_blocks(&mut svg, blocks);
    svg.push_str("</g>\n</svg>\n");
    svg
}

fn rect(svg: &mut String, x: f64, y: f64, w: f64, h: f64, colour: u32, opacity: f64) {
    let _ = writeln!(
        svg,
        "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" fill=\"#{colour:06x}\" fill-opacity=\"{opacity:.2}\"/>"
    );
}

// Integer eighth-cell coordinates keep neighbouring edges exact while merging.
struct BlockRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    colour: u32,
    opacity: u8,
}

fn paint_blocks(svg: &mut String, mut blocks: Vec<BlockRect>) {
    blocks.sort_unstable_by_key(|r| (r.y, r.h, r.colour, r.opacity, r.x));
    let mut runs: Vec<BlockRect> = Vec::new();
    for r in blocks {
        if let Some(last) = runs.last_mut()
            && (last.y, last.h, last.colour, last.opacity) == (r.y, r.h, r.colour, r.opacity)
            && last.x + last.w == r.x
        {
            last.w += r.w;
        } else {
            runs.push(r);
        }
    }
    for r in runs {
        rect(
            svg,
            f64::from(r.x) * CELL_WIDTH / 8.0,
            f64::from(r.y) * CELL_HEIGHT / 8.0,
            f64::from(r.w) * CELL_WIDTH / 8.0,
            f64::from(r.h) * CELL_HEIGHT / 8.0,
            r.colour,
            f64::from(r.opacity) / 4.0,
        );
    }
}

fn block(blocks: &mut Vec<BlockRect>, ch: char, x: u16, y: u16, fg: u32) {
    let mut paint = |dx, dy, w, h, opacity| {
        blocks.push(BlockRect {
            x: u32::from(x) * 8 + dx,
            y: u32::from(y) * 8 + dy,
            w,
            h,
            colour: fg,
            opacity,
        });
    };
    match ch {
        '▀' => paint(0, 0, 8, 4, 4),
        '\u{2581}'..='\u{2588}' => {
            let h = ch as u32 - 0x2580;
            paint(0, 8 - h, 8, h, 4);
        }
        '\u{2589}'..='\u{258f}' => {
            paint(0, 0, 0x2590 - ch as u32, 8, 4);
        }
        '▐' => paint(4, 0, 4, 8, 4),
        '\u{2591}'..='\u{2593}' => {
            paint(0, 0, 8, 8, (ch as u32 - 0x2590) as u8);
        }
        '▔' => paint(0, 0, 8, 1, 4),
        '▕' => paint(7, 0, 1, 8, 4),
        '\u{2596}'..='\u{259f}' => {
            // Quadrant bits: upper left, upper right, lower left, lower right.
            let masks = [
                0b0100, 0b1000, 0b0001, 0b1101, 0b1001, 0b0111, 0b1011, 0b0010, 0b0110, 0b1110,
            ];
            let mask = masks[ch as usize - 0x2596];
            for bit in 0..4 {
                if mask & (1 << bit) != 0 {
                    paint(bit % 2 * 4, bit / 2 * 4, 4, 4, 4);
                }
            }
        }
        _ => unreachable!("only block elements reach this function"),
    }
}

fn braille(svg: &mut String, ch: char, x: f64, y: f64, fg: u32) {
    let bits = ch as u32 - 0x2800;
    // Unicode numbers dots down the left column (1,2,3), down the right (4,5,6),
    // then across the last row (7,8), rather than down two four-dot columns.
    for (bit, column, row) in [
        (0, 0, 0),
        (1, 0, 1),
        (2, 0, 2),
        (3, 1, 0),
        (4, 1, 1),
        (5, 1, 2),
        (6, 0, 3),
        (7, 1, 3),
    ] {
        if bits & (1 << bit) != 0 {
            let cx = x + (f64::from(column) + 0.5) * CELL_WIDTH / 2.0;
            let cy = y + (f64::from(row) + 0.5) * CELL_HEIGHT / 4.0;
            let _ = writeln!(
                svg,
                "<circle cx=\"{cx:.2}\" cy=\"{cy:.2}\" r=\"1.20\" fill=\"#{fg:06x}\"/>"
            );
        }
    }
}

fn escape_text(svg: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => svg.push_str("&amp;"),
            '<' => svg.push_str("&lt;"),
            '>' => svg.push_str("&gt;"),
            '"' => svg.push_str("&quot;"),
            '\'' => svg.push_str("&apos;"),
            '\u{0}'..='\u{8}' | '\u{b}'..='\u{c}' | '\u{e}'..='\u{1f}' => svg.push('\u{fffd}'),
            _ => svg.push(ch),
        }
    }
}

fn colours(cell: &Cell) -> (u32, u32) {
    let fg = colour(cell.fg, FOREGROUND);
    let bg = colour(cell.bg, BACKGROUND);
    if cell.modifier.contains(Modifier::REVERSED) {
        (bg, fg)
    } else {
        (fg, bg)
    }
}

fn colour(colour: Color, default: u32) -> u32 {
    let index = match colour {
        Color::Reset => return default,
        Color::Rgb(r, g, b) => return (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        Color::Black => 0,
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::Gray => 7,
        Color::DarkGray => 8,
        Color::LightRed => 9,
        Color::LightGreen => 10,
        Color::LightYellow => 11,
        Color::LightBlue => 12,
        Color::LightMagenta => 13,
        Color::LightCyan => 14,
        Color::White => 15,
        Color::Indexed(index) => index,
    };
    match index {
        0..=15 => [
            0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0,
            0x808080, 0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
        ][usize::from(index)],
        16..=231 => {
            let i = u32::from(index - 16);
            let level = |v| if v == 0 { 0 } else { 55 + v * 40 };
            (level(i / 36) << 16) | (level(i / 6 % 6) << 8) | level(i % 6)
        }
        232..=255 => u32::from(8 + (index - 232) * 10) * 0x010101,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::Style;

    #[test]
    fn mixed_buffer_preserves_geometry_bold_and_double_width_hangul() {
        let mut buf = Buffer::empty(Rect::new(4, 7, 6, 2));
        buf.set_string(4, 7, "▀⡁한X", Style::new().add_modifier(Modifier::BOLD));
        buf.set_string(4, 8, "░▒▓", Style::new());
        let svg = to_svg(&buf);
        assert!(svg.contains("viewBox=\"0 0 57.60 40.00\""));
        assert_eq!(svg.matches("<rect ").count(), 6); // Two row backgrounds + four blocks.
        assert_eq!(svg.matches("<circle ").count(), 2);
        assert_eq!(svg.matches("<text ").count(), 2);
        assert!(svg.contains(
            "<rect x=\"0.00\" y=\"0.00\" width=\"9.60\" height=\"10.00\" fill=\"#efefef\""
        ));
        assert!(svg.contains("<circle cx=\"12.00\" cy=\"2.50\""));
        assert!(svg.contains("<circle cx=\"12.00\" cy=\"17.50\""));
        assert!(svg.contains("<text x=\"19.20\" y=\"16.00\" fill=\"#efefef\" font-weight=\"700\" textLength=\"19.20\" lengthAdjust=\"spacingAndGlyphs\">한</text>"));
        assert!(svg.contains("<text x=\"38.40\" y=\"16.00\""));
        for opacity in ["0.25", "0.50", "0.75"] {
            assert_eq!(
                svg.matches(&format!("fill-opacity=\"{opacity}\"")).count(),
                1
            );
        }
    }

    #[test]
    fn block_elements_use_exact_eighths_halves_and_quadrants() {
        let buf = Buffer::with_lines(["▀▄█▏▉▐░▒▓▔▕▟"]);
        let svg = to_svg(&buf);
        assert_eq!(svg.matches("<rect ").count(), 13);
        assert!(!svg.contains("<text "));
        for geometry in [
            "x=\"9.60\" y=\"10.00\" width=\"9.60\" height=\"10.00\"",
            "x=\"19.20\" y=\"0.00\" width=\"10.80\" height=\"20.00\"",
            "x=\"38.40\" y=\"0.00\" width=\"8.40\" height=\"20.00\"",
            "x=\"52.80\" y=\"0.00\" width=\"4.80\" height=\"20.00\"",
            "x=\"86.40\" y=\"0.00\" width=\"9.60\" height=\"2.50\"",
            "x=\"104.40\" y=\"0.00\" width=\"1.20\" height=\"20.00\"",
            "x=\"110.40\" y=\"0.00\" width=\"4.80\" height=\"10.00\"",
            "x=\"105.60\" y=\"10.00\" width=\"9.60\" height=\"10.00\"",
        ] {
            assert!(svg.contains(geometry), "missing {geometry}: {svg}");
        }
        for code in 0x2580..=0x259f {
            let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
            buf[(0, 0)].set_char(char::from_u32(code).unwrap());
            let svg = to_svg(&buf);
            assert!(!svg.contains("<text "));
            assert!(svg.matches("<rect ").count() >= 2);
        }
    }

    #[test]
    fn adjacent_full_partial_and_shaded_blocks_share_horizontal_rectangles() {
        let svg = to_svg(&Buffer::with_lines(["████▄▄▄▄▀▀▀▀▁▁▁▁░░░░"]));
        assert_eq!(svg.matches("<rect ").count(), 6); // One background + five block runs.
        for geometry in [
            "x=\"0.00\" y=\"0.00\" width=\"38.40\" height=\"20.00\"",
            "x=\"38.40\" y=\"10.00\" width=\"38.40\" height=\"10.00\"",
            "x=\"76.80\" y=\"0.00\" width=\"38.40\" height=\"10.00\"",
            "x=\"115.20\" y=\"17.50\" width=\"38.40\" height=\"2.50\"",
            "x=\"153.60\" y=\"0.00\" width=\"38.40\" height=\"20.00\" fill=\"#efefef\" fill-opacity=\"0.25\"",
        ] {
            assert!(svg.contains(geometry), "missing {geometry}: {svg}");
        }
    }

    #[test]
    fn block_runs_stop_at_gaps_colour_changes_and_hidden_cells() {
        let mut buf = Buffer::with_lines(["████ ████"]);
        for x in 0..2 {
            buf[(x, 0)].set_fg(Color::Rgb(0xe7, 0x66, 0x24));
        }
        for x in 2..4 {
            buf[(x, 0)].set_fg(Color::Rgb(0x33, 0x8c, 0xed));
        }
        buf[(7, 0)].set_style(Style::new().add_modifier(Modifier::HIDDEN));
        let svg = to_svg(&buf);
        assert_eq!(svg.matches("<rect ").count(), 5); // Background + four separate runs.
        for geometry in [
            "x=\"0.00\" y=\"0.00\" width=\"19.20\" height=\"20.00\" fill=\"#e76624\"",
            "x=\"19.20\" y=\"0.00\" width=\"19.20\" height=\"20.00\" fill=\"#338ced\"",
            "x=\"48.00\" y=\"0.00\" width=\"19.20\" height=\"20.00\" fill=\"#efefef\"",
            "x=\"76.80\" y=\"0.00\" width=\"9.60\" height=\"20.00\" fill=\"#efefef\"",
        ] {
            assert!(svg.contains(geometry), "missing {geometry}: {svg}");
        }
    }

    #[test]
    fn braille_bits_follow_unicode_dot_positions_including_the_bottom_row() {
        let positions = [
            (2.4, 2.5),
            (2.4, 7.5),
            (2.4, 12.5),
            (7.2, 2.5),
            (7.2, 7.5),
            (7.2, 12.5),
            (2.4, 17.5),
            (7.2, 17.5),
        ];
        for (bit, (x, y)) in positions.into_iter().enumerate() {
            let mut buf = Buffer::empty(Rect::new(0, 0, 1, 1));
            buf[(0, 0)].set_char(char::from_u32(0x2800 + (1 << bit)).unwrap());
            let svg = to_svg(&buf);
            assert_eq!(svg.matches("<circle ").count(), 1);
            assert!(svg.contains(&format!("cx=\"{x:.2}\" cy=\"{y:.2}\" r=\"1.20\"")));
        }
        for (symbol, dots) in [("⠀", 0), ("⣿", 8)] {
            let svg = to_svg(&Buffer::with_lines([symbol]));
            assert_eq!(svg.matches("<circle ").count(), dots);
            assert!(!svg.contains("<text "));
        }
    }

    #[test]
    fn backgrounds_colours_and_xml_text_are_preserved() {
        let mut buf = Buffer::with_lines(["<&한"]);
        buf[(0, 0)].set_bg(Color::Rgb(0x12, 0x34, 0x56));
        buf[(1, 0)].set_bg(Color::Rgb(0x12, 0x34, 0x56));
        let svg = to_svg(&buf);
        assert_eq!(svg.matches("<rect ").count(), 2);
        assert!(svg.contains("width=\"19.20\" height=\"20.00\" fill=\"#123456\""));
        assert!(svg.contains("fill=\"#191919\""));
        assert!(svg.contains(">&lt;</text>"));
        assert!(svg.contains(">&amp;</text>"));
        assert_eq!(colour(Color::Indexed(196), 0), 0xff0000);
        assert_eq!(colour(Color::Indexed(255), 0), 0xeeeeee);
        buf[(0, 0)].set_style(Style::new().add_modifier(Modifier::REVERSED));
        assert_eq!(colours(&buf[(0, 0)]), (0x123456, FOREGROUND));
    }
}
