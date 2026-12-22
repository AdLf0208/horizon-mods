// Public closing quotes and a viewer-specific live quote on a 128 x 128 map.
// Red is the cost to buy, green the proceeds of selling. Older reference-only
// history is shown separately in gray.
use super::smp_market::Price;

pub const SIZE: usize = 128;

/// `MapColor` ids, with the brightest shade (2).
const fn c(id: u8, shade: u8) -> u8 {
    id * 4 + shade
}
pub const BACKGROUND: u8 = c(29, 0); // COLOR_BLACK, dark
const GRID: u8 = c(21, 3); // COLOR_GRAY, darkest
const AXIS: u8 = c(22, 0); // COLOR_LIGHT_GRAY
const TEXT: u8 = c(8, 2); // SNOW
const DIM: u8 = c(22, 2); // COLOR_LIGHT_GRAY
pub const UP: u8 = c(19, 2); // COLOR_LIGHT_GREEN
pub const DOWN: u8 = c(28, 2); // COLOR_RED
/// 3 x 5 glyphs, rows top to bottom, 3 bits each (bit 2 = left).
fn glyph(ch: char) -> [u8; 5] {
    match ch.to_ascii_uppercase() {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 3, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        'A' => [2, 5, 7, 5, 5],
        'B' => [6, 5, 6, 5, 6],
        'C' => [3, 4, 4, 4, 3],
        'D' => [6, 5, 5, 5, 6],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'G' => [3, 4, 5, 5, 3],
        'H' => [5, 5, 7, 5, 5],
        'I' => [7, 2, 2, 2, 7],
        'J' => [1, 1, 1, 5, 2],
        'K' => [5, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        'M' => [5, 7, 7, 5, 5],
        'N' => [6, 5, 5, 5, 5],
        'O' => [2, 5, 5, 5, 2],
        'P' => [6, 5, 6, 4, 4],
        'Q' => [2, 5, 5, 6, 3],
        'R' => [6, 5, 6, 5, 5],
        'S' => [3, 4, 2, 1, 6],
        'T' => [7, 2, 2, 2, 2],
        'U' => [5, 5, 5, 5, 7],
        'V' => [5, 5, 5, 5, 2],
        'W' => [5, 5, 7, 7, 5],
        'X' => [5, 5, 2, 5, 5],
        'Y' => [5, 5, 2, 2, 2],
        'Z' => [7, 1, 2, 4, 7],
        '.' => [0, 0, 0, 0, 2],
        ',' => [0, 0, 0, 2, 4],
        ':' => [0, 2, 0, 2, 0],
        '%' => [5, 1, 2, 4, 5],
        '+' => [0, 2, 7, 2, 0],
        '-' => [0, 0, 7, 0, 0],
        '/' => [1, 1, 2, 4, 4],
        '^' => [2, 7, 7, 0, 0],
        '~' => [0, 0, 7, 7, 2],
        _ => [0; 5],
    }
}

/// A picture being drawn.
pub struct Canvas(pub Vec<u8>);

impl Canvas {
    fn new() -> Self {
        Self(vec![BACKGROUND; SIZE * SIZE])
    }
    fn set(&mut self, x: i32, y: i32, color: u8) {
        if (0..SIZE as i32).contains(&x) && (0..SIZE as i32).contains(&y) {
            self.0[y as usize * SIZE + x as usize] = color;
        }
    }
    /// Text from `x`, `y` (top left), 4 pixels a character.
    pub fn text(&mut self, x: i32, y: i32, s: &str, color: u8) {
        for (i, ch) in s.chars().enumerate() {
            // `▲` `▼` as the font's arrows.
            let ch = match ch {
                '▲' => '^',
                '▼' => '~',
                c => c,
            };
            for (row, bits) in glyph(ch).iter().enumerate() {
                for col in 0..3 {
                    if bits & (4 >> col) != 0 {
                        self.set(x + i as i32 * 4 + col, y + row as i32, color);
                    }
                }
            }
        }
    }
    fn line(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32), color: u8) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, dx + dy);
        loop {
            // Alternate colors where both sides occupy the same pixels.
            let along = if dx >= -dy { x } else { y };
            if color != UP || along % 2 == 0 || self.0[y as usize * SIZE + x as usize] != DOWN {
                self.set(x, y, color);
            }
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }
}

/// Age in whole chart intervals. A missing quote marks a legacy close.
#[derive(Clone, Copy)]
pub struct Sample {
    pub age: i64,
    pub quote: Option<Price>,
    pub reference: f64,
}

impl Sample {
    fn values(self) -> [f64; 3] {
        match self.quote {
            Some(p) => [0.0, p.buy as f64, p.sell as f64],
            None => [self.reference, 0.0, 0.0],
        }
    }
}

pub fn short(v: f64) -> String {
    for (unit, suffix) in [
        (1e18, "E"),
        (1e15, "P"),
        (1e12, "T"),
        (1e9, "B"),
        (1e6, "M"),
        (1e3, "K"),
    ] {
        if v >= unit * 0.99995 && v >= 10_000.0 {
            return format!("{:.1}{suffix}", v / unit);
        }
    }
    if v.fract() == 0.0 || v >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn duration(age: i64, span: &str) -> String {
    if span == "24H" && age < 60 {
        return format!("{age}M");
    }
    let hours = if span == "24H" { age / 60 } else { age };
    if span == "7D" && hours >= 24 {
        format!("{}D", hours / 24)
    } else {
        format!("{hours}H")
    }
}

pub fn render(title: &str, span: &str, history: &[Sample], live: Price) -> Vec<u8> {
    let mut c = Canvas::new();
    c.text(2, 2, &title.chars().take(26).collect::<String>(), TEXT);
    c.text(126 - span.len() as i32 * 4, 2, span, DIM);
    let side = |n: i64| match n {
        ..=0 => "-".to_owned(),
        1..=9_999_999_999 => n.to_string(),
        _ => short(n as f64),
    };
    let buy = format!("BUY {}", side(live.buy));
    let sell = format!("SELL {}", side(live.sell));
    c.text(2, 10, &buy, if live.buy > 0 { DOWN } else { DIM });
    c.text(
        126 - sell.len() as i32 * 4,
        10,
        &sell,
        if live.sell > 0 { UP } else { DIM },
    );

    let mut history = history
        .iter()
        .copied()
        .filter(|s| s.age > 0)
        .skip_while(|s| !s.values().iter().any(|v| *v > 0.0))
        .peekable();
    let Some(&first) = history.peek() else {
        c.text(26, 60, "WAITING FOR HISTORY", DIM);
        return c.0;
    };
    let samples = history.chain([Sample {
        age: 0,
        quote: Some(live),
        reference: 0.0,
    }]);
    let (mut low, mut high) = samples
        .clone()
        .flat_map(Sample::values)
        .filter(|v| *v > 0.0)
        .fold((f64::MAX, 0.0_f64), |(lo, hi), v| (lo.min(v), hi.max(v)));
    if low == high {
        let pad = (low * 0.01).ceil().max(1.0);
        low -= pad;
        high += pad;
    }

    // Keep distinct ticks for narrow spreads that round to the same abbreviation.
    let precise = short(low) == short(high) && high < 1e10;
    let tick = |v: f64| {
        if precise { format!("{v:.0}") } else { short(v) }
    };
    let labels = [tick(high), tick((low + high) / 2.0), tick(low)];
    let left = 5 + labels.iter().map(String::len).max().unwrap() as i32 * 4;
    let right = 124;
    let top = 22;
    let bottom = 110;
    for i in 0..=4 {
        let y = top + (bottom - top) * i / 4;
        for x in (left..=right).step_by(2) {
            c.set(x, y, GRID);
        }
        let x = left + (right - left) * i / 4;
        for y in (top..=bottom).step_by(2) {
            c.set(x, y, GRID);
        }
        if i % 2 == 0 {
            let label = &labels[i as usize / 2];
            if i != 2 || (label != &labels[0] && label != &labels[2]) {
                c.text(left - 3 - label.len() as i32 * 4, y - 2, label, DIM);
            }
        }
    }
    c.line((left - 2, top), (left - 2, bottom + 3), AXIS);
    c.line((left - 2, bottom + 3), (right, bottom + 3), AXIS);
    c.text(left, 119, &format!("-{}", duration(first.age, span)), DIM);
    c.text(114, 119, "NOW", DIM);
    if first.quote.is_none() {
        c.text(79, 119, "REF", DIM);
    }

    for (side, color) in [DIM, DOWN, UP].into_iter().enumerate() {
        let mut previous = None;
        for sample in samples.clone() {
            let value = sample.values()[side];
            if value <= 0.0 {
                previous = None;
                continue;
            }
            let x = right
                - (f64::from(right - left) * sample.age.min(first.age) as f64 / first.age as f64)
                    .round() as i32;
            let y =
                bottom - (f64::from(bottom - top) * (value - low) / (high - low)).round() as i32;
            let point = (x, y);
            // Avoid connecting across downtime or a closed side.
            let start = match previous {
                Some((age, prev)) if age == sample.age + 1 => prev,
                _ => point,
            };
            c.line(start, point, color);
            if sample.age == 0 {
                for dy in -1..=1 {
                    c.line((x - 1, y + dy), (x + 1, y + dy), color);
                }
            }
            previous = Some((sample.age, point));
        }
    }
    c.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(age: i64, buy: i64, sell: i64) -> Sample {
        Sample {
            age,
            quote: Some(Price { buy, sell }),
            reference: 0.0,
        }
    }

    #[test]
    fn header_shows_both_sides_even_without_history() {
        for (sell, expected, color) in [(20, "SELL 20", UP), (0, "SELL -", DIM)] {
            let pic = render("Smoker", "24H", &[], Price { buy: 52, sell });
            let mut label = Canvas::new();
            label.text(2, 10, "BUY 52", DOWN);
            label.text(126 - expected.len() as i32 * 4, 10, expected, color);
            assert_eq!(pic[10 * SIZE..15 * SIZE], label.0[10 * SIZE..15 * SIZE]);
        }
    }

    #[test]
    fn both_ranges_share_one_scale_and_end_at_the_viewers_quote() {
        for span in ["24H", "7D"] {
            let pic = render(
                "Smoker",
                span,
                &[close(1, 60, 20)],
                Price { buy: 50, sell: 40 },
            );
            assert_eq!(pic.len(), SIZE * SIZE);
            assert_eq!(pic[22 * SIZE + 13], DOWN);
            assert_eq!(pic[110 * SIZE + 13], UP);
            assert_eq!(pic[44 * SIZE + 124], DOWN);
            assert_eq!(pic[66 * SIZE + 124], UP);
        }
    }

    #[test]
    fn legacy_points_and_missing_intervals_do_not_become_quotes() {
        let old = Sample {
            age: 4,
            quote: None,
            reference: 60.0,
        };
        let pic = render(
            "X",
            "7D",
            &[old, close(3, 60, 0)],
            Price { buy: 60, sell: 20 },
        );
        assert_eq!(pic[22 * SIZE + 13], DIM);
        assert!(pic[22 * SIZE + 14..22 * SIZE + 110].contains(&DOWN));
        for row in pic.as_chunks::<SIZE>().0.iter().take(112).skip(20) {
            assert!(!row[13..122].contains(&UP));
            assert!(!row[55..122].contains(&DOWN));
        }
    }

    #[test]
    fn flat_coincident_sides_remain_visible() {
        let pic = render("Wheat", "7D", &[close(1, 2, 2)], Price { buy: 2, sell: 2 });
        let line = &pic[66 * SIZE + 30..66 * SIZE + 100];
        assert!(line.contains(&UP) && line.contains(&DOWN));
        assert_eq!(short(412.4), "412");
        assert_eq!(short(41.24), "41.2");
        assert_eq!(short(12_400.0), "12.4K");
    }
}
