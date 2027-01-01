//! Micro-benchmarks of the work that must stay off the drawing thread's budget: Markdown while an answer streams,
//! and the screen codec. `cargo bench -p agenthub-core` prints the median and 95th percentile of each.
use std::hint::black_box;
use std::time::{Duration, Instant};

use agenthub_core::markdown::Document;
use agenthub_core::screen::{
    DEFAULT_QUALITY, EncodedRect, Frame, Rect, ScreenEncoder, ScreenImage,
};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;

fn report(name: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let median = samples[samples.len() / 2];
    let p95 = samples[samples.len() * 95 / 100];
    println!(
        "{name:<58} median {:>10.3} ms   p95 {:>10.3} ms   (n={})",
        ms(median),
        ms(p95),
        samples.len()
    );
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn time(runs: usize, mut work: impl FnMut()) -> Vec<Duration> {
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed()
        })
        .collect()
}

/// A long answer as agents write them: headings, prose, lists, tables and code.
fn answer(bytes: usize) -> String {
    let section = "## Step\n\nThe **parser** keeps finished blocks and re-reads only the *last* one, so a long answer \
        streams with `constant` work per delta. See [the docs](https://example.com/docs) for more.\n\n\
        - first point with some text\n- second point with `code`\n- [x] a task\n\n\
        | column | value |\n|:--|--:|\n| a | 1 |\n| b | 2 |\n\n\
        ```rust\nfn main() {\n    let items: Vec<u32> = (0..10).collect();\n    println!(\"{}\", items.len()); // count\n}\n```\n\n";
    let mut text = String::with_capacity(bytes + section.len());
    while text.len() < bytes {
        text.push_str(section);
    }
    text
}

fn markdown() {
    let base = answer(200 * 1024);
    let delta = "more words arrive ";
    let mut doc = Document::new();
    for piece in base.as_bytes().chunks(64) {
        doc.push(std::str::from_utf8(piece).expect("ASCII"));
    }
    doc.push("A paragraph being written: ");
    report(
        "markdown: append 18 B to a 200 KB answer (prose)",
        time(2000, || doc.push(black_box(delta))),
    );

    let mut code = Document::parse(&base);
    code.push("```python\n");
    for i in 0..3000 {
        code.push(&format!("value_{i} = compute({i})  # a comment\n"));
    }
    report(
        "markdown: append a line to a 200 KB answer (open code)",
        time(2000, || code.push(black_box("x = 1  # more\n"))),
    );

    let megabyte = answer(1024 * 1024);
    report(
        "markdown: parse 1 MB at once",
        time(10, || drop(black_box(Document::parse(&megabyte)))),
    );
    let streamed = time(3, || {
        let mut doc = Document::new();
        for piece in megabyte.as_bytes().chunks(40) {
            doc.push(std::str::from_utf8(piece).expect("ASCII"));
        }
        black_box(doc.blocks().len());
    });
    report(
        "markdown: stream 1 MB in 40 B deltas (whole answer)",
        streamed,
    );
}

/// A desktop-like screen: text-ish noise on a light background.
fn screen() -> Vec<u8> {
    let mut pixels = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    let mut seed = 0x2545_f491u32;
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let (x, y) = (index as u32 % WIDTH, index as u32 / WIDTH);
        let ink = (y % 18 < 12) && (x % 9 < 6) && seed.is_multiple_of(3);
        let shade = if ink { 40 } else { 235 - (y / 8) as u8 % 20 };
        *pixel = [shade, shade, shade.saturating_add(10), 255];
    }
    pixels
}

fn frame<'a>(pixels: &'a [u8], dirty: Option<&'a [Rect]>) -> Frame<'a> {
    Frame {
        width: WIDTH,
        height: HEIGHT,
        stride: WIDTH as usize * 4,
        bgra: pixels,
        dirty,
    }
}

fn codec() {
    let mut pixels = screen();
    let mut encoder = ScreenEncoder::new(DEFAULT_QUALITY);
    let full = encoder.encode(&frame(&pixels, None)).unwrap().unwrap();
    report(
        "screen: encode 1920x1080, fully changed",
        time(30, || {
            encoder.reset();
            black_box(encoder.encode(&frame(&pixels, None)).unwrap());
        }),
    );
    let bytes: usize = full.iter().map(|r| r.jpeg.len()).sum();
    println!(
        "{:<58} {} rectangles, {} KB",
        "screen: fully changed frame on the wire",
        full.len(),
        bytes / 1024
    );

    let mut line_rects: Vec<EncodedRect> = Vec::new();
    let mut flip = 0u8;
    report(
        "screen: encode 1920x1080, one changed line (OS dirty rect)",
        time(200, || {
            flip = flip.wrapping_add(1);
            let row = (500 * WIDTH * 4) as usize;
            pixels[row..row + (WIDTH * 4) as usize].fill(flip);
            let dirty = [Rect::new(0, 500, WIDTH, 1)];
            line_rects = encoder
                .encode(&frame(&pixels, Some(&dirty)))
                .unwrap()
                .unwrap();
        }),
    );
    report(
        "screen: encode 1920x1080, one changed line (no dirty rect)",
        time(100, || {
            flip = flip.wrapping_add(1);
            let row = (700 * WIDTH * 4) as usize;
            pixels[row..row + (WIDTH * 4) as usize].fill(flip);
            black_box(encoder.encode(&frame(&pixels, None)).unwrap());
        }),
    );
    let line_bytes: usize = line_rects.iter().map(|r| r.jpeg.len()).sum();
    println!(
        "{:<58} {} rectangles, {} KB",
        "screen: one-line change on the wire",
        line_rects.len(),
        line_bytes / 1024
    );

    let mut image = ScreenImage::new(WIDTH, HEIGHT).unwrap();
    report(
        "screen: decode 1920x1080, fully changed",
        time(30, || drop(black_box(image.apply(&full).unwrap()))),
    );
    report(
        "screen: decode 1920x1080, one changed line",
        time(200, || drop(black_box(image.apply(&line_rects).unwrap()))),
    );
}

fn main() {
    println!(
        "{} threads available",
        std::thread::available_parallelism().map_or(1, |n| n.get())
    );
    markdown();
    codec();
}
