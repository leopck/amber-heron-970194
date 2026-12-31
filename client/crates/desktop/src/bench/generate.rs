//! A long, varied conversation for `--bench-scroll`: prose, lists, code, tables and pictures, the same every run.

const WORDS: &[&str] = &[
    "the", "server", "answer", "streams", "every", "token", "while", "a", "laptop", "scrolls", "through", "long",
    "history", "without", "dropping", "frames", "rows", "are", "shaped", "once", "and", "kept", "pictures", "decode",
    "off", "drawing", "thread", "memory", "stays", "bounded", "agent", "controls", "screen", "with", "low", "latency",
    "markdown", "blocks", "split", "into", "small", "pieces", "so", "nothing", "blocks", "input",
];

/// xorshift64*, so the conversation is identical on every run and every machine.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn sentence(rng: &mut Rng, out: &mut String) {
    let len = 6 + rng.below(14);
    for i in 0..len {
        let word = WORDS[rng.below(WORDS.len())];
        if i == 0 {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                out.extend(first.to_uppercase());
                out.push_str(chars.as_str());
            }
        } else {
            out.push(' ');
            match rng.below(12) {
                0 => {
                    out.push_str("**");
                    out.push_str(word);
                    out.push_str("**");
                }
                1 => {
                    out.push('`');
                    out.push_str(word);
                    out.push('`');
                }
                _ => out.push_str(word),
            }
        }
    }
    out.push_str(". ");
}

fn paragraph(rng: &mut Rng, out: &mut String) {
    for _ in 0..2 + rng.below(5) {
        sentence(rng, out);
    }
    out.push_str("\n\n");
}

fn code(rng: &mut Rng, out: &mut String) {
    out.push_str("```rust\n");
    for i in 0..4 + rng.below(30) {
        let word = WORDS[rng.below(WORDS.len())];
        out.push_str(&format!("    let {word}_{i} = compute(\"{word}\", {});\n", rng.below(1000)));
    }
    out.push_str("```\n\n");
}

fn table(rng: &mut Rng, out: &mut String) {
    out.push_str("| Name | Frames | Memory | Note |\n|---|---:|---:|---|\n");
    for _ in 0..3 + rng.below(6) {
        let w = WORDS[rng.below(WORDS.len())];
        out.push_str(&format!("| {w} | {} | {} MB | {} {} |\n", rng.below(240), rng.below(512), WORDS[rng.below(WORDS.len())], w));
    }
    out.push('\n');
}

fn list(rng: &mut Rng, out: &mut String) {
    for _ in 0..2 + rng.below(4) {
        out.push_str("- ");
        sentence(rng, out);
        out.push('\n');
    }
    out.push('\n');
}

/// Markdown of the answer to turn `index`. Every 7th answer has a picture, every 3rd a code block, every 5th a table.
pub fn answer(index: usize, rng: &mut Rng) -> String {
    let mut out = String::new();
    if index.is_multiple_of(4) {
        out.push_str(&format!("## Step {index}\n\n"));
    }
    paragraph(rng, &mut out);
    if index.is_multiple_of(3) {
        code(rng, &mut out);
    }
    if index.is_multiple_of(2) {
        list(rng, &mut out);
    }
    if index.is_multiple_of(5) {
        table(rng, &mut out);
    }
    if index.is_multiple_of(7) {
        out.push_str(&format!("![chart {index}](bench://image/{index})\n\n"));
    }
    if index.is_multiple_of(9) {
        out.push_str("长对话也要流畅地滚动，*图片*和**代码**都不会卡顿。 Mixed text with emoji 🚀✅📈 and `代码`.\n\n");
    }
    paragraph(rng, &mut out);
    out
}

pub fn prompt(index: usize, rng: &mut Rng) -> String {
    let mut out = format!("Question {index}: ");
    sentence(rng, &mut out);
    out.trim_end().to_owned()
}

/// A picture for `bench://image/<n>`: a gradient with stripes, so each one differs, at most `max_px` wide.
pub fn picture(n: u64, max_px: u32) -> (u32, u32, Vec<u8>) {
    let width = max_px.min(640);
    let height = width * 9 / 16;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let stripe = ((x + y + n as u32 * 13) / 24).is_multiple_of(2);
            let r = (x * 255 / width) as u8;
            let g = (y * 255 / height) as u8;
            let b = if stripe { 200 } else { (n * 37 % 255) as u8 };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    (width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_conversation() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        assert_eq!(answer(21, &mut a), answer(21, &mut b));
    }

    #[test]
    fn answers_contain_every_kind_of_block() {
        let text = answer(210, &mut Rng::new(1));
        assert!(text.contains("```rust"), "code");
        assert!(text.contains("|---|"), "table");
        assert!(text.contains("![chart 210]"), "picture");
        assert!(text.contains("\n- "), "list");
    }

    #[test]
    fn pictures_have_the_size_they_claim() {
        let (w, h, rgba) = picture(3, 400);
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        assert!(w <= 400);
    }
}
