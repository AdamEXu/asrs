//! The pixel strips `scrollersMain` records with its `pixels` op, and how a drawn strip is held
//! against one.

use asrs_parity::json::Json;

/// How far a channel may be off: antialiasing between rasterizers.
const LEVELS: u8 = 12;

pub type Strip = Vec<Vec<[u8; 3]>>;

/// The rows a record's runs spell out.
pub fn expand(rows: &Json) -> Strip {
    let mut out = Vec::new();
    for row in rows.as_array().expect("rows") {
        let [count, runs] = row.as_array().expect("a row") else {
            panic!("a row is a count and its runs");
        };
        let mut line = Vec::new();
        for run in runs.as_str().expect("runs").to_string_lossy().split(' ') {
            let (n, color) = run.split_once(':').expect("a run");
            let channel = |i: usize| u8::from_str_radix(&color[i..i + 2], 16).expect("hex");
            let color = [channel(0), channel(2), channel(4)];
            line.extend(std::iter::repeat_n(color, n.parse().expect("a length")));
        }
        let count = count.as_f64().expect("a count") as usize;
        out.extend(std::iter::repeat_n(line, count));
    }
    out
}

/// The first pixel that differs by more than antialiasing does between rasterizers.
pub fn differs(want: &[Vec<[u8; 3]>], got: &[Vec<[u8; 3]>]) -> Option<String> {
    assert_eq!(want.len(), got.len(), "rows");
    let hex = |row: &[[u8; 3]]| {
        row.iter()
            .map(|[r, ..]| format!(" {r:02x}"))
            .collect::<String>()
    };
    for (y, (want, got)) in want.iter().zip(got).enumerate() {
        assert_eq!(want.len(), got.len(), "columns");
        let off = |(w, g): (&[u8; 3], &[u8; 3])| (0..3).any(|c| w[c].abs_diff(g[c]) > LEVELS);
        if let Some(x) = want.iter().zip(got).position(off) {
            let (want, got) = (hex(want), hex(got));
            return Some(format!("({x}, {y}): recorded{want}, drawn{got}"));
        }
    }
    None
}

/// The most any channel is off by.
pub fn largest(want: &[Vec<[u8; 3]>], got: &[Vec<[u8; 3]>]) -> u8 {
    let pixels = want.iter().flatten().zip(got.iter().flatten());
    let channels = pixels.flat_map(|(w, g)| (0..3).map(|c| w[c].abs_diff(g[c])));
    channels.max().unwrap_or(0)
}
