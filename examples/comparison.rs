//! Draws the comparison of the README, for light and dark pages: cargo run --example comparison
//! The numbers are the ones that tests/screen.rs gives.

use std::{fmt::Write, fs};

const PROGRAMS: [&str; 6] = [
    "notepad.rs",
    "Windows 11 Notepad",
    "Classic Notepad",
    "Notepad4",
    "Notepad3",
    "Notepad++",
];

struct Panel {
    title: &'static str,
    about: &'static str,
    /// In the order of the programs.
    values: [u32; 6],
}

const PANELS: [Panel; 4] = [
    Panel {
        title: "Time to open",
        about: "milliseconds until the window shows",
        values: [31, 184, 47, 54, 106, 308],
    },
    Panel {
        title: "Time to open 100 MB",
        about: "milliseconds until the end of the file shows",
        values: [305, 3540, 437, 1145, 3829, 646],
    },
    Panel {
        title: "Memory",
        about: "MB with an empty window",
        values: [3, 101, 3, 59, 62, 67],
    },
    Panel {
        title: "Memory with 100 MB open",
        about: "MB with the file in the window",
        values: [118, 682, 211, 180, 339, 280],
    },
];

struct Colors {
    name: &'static str,
    ink: &'static str,
    soft: &'static str,
    ours: &'static str,
    others: &'static str,
    axis: &'static str,
}

const COLORS: [Colors; 2] = [
    Colors {
        name: "light",
        ink: "#1b1b1b",
        soft: "#5f5f5f",
        ours: "#b7410e",
        others: "#b4b4b4",
        axis: "#c2c2c2",
    },
    Colors {
        name: "dark",
        ink: "#ececec",
        soft: "#a3a3a3",
        ours: "#e8743f",
        others: "#5f6368",
        axis: "#474747",
    },
];

const WIDTH: u32 = 880;
/// Of a panel, and of the space between two of them.
const PANEL: (u32, u32) = (420, 230);
const GAP: u32 = 40;
/// Where the bars start, and how long the longest one is. The names have room for wide letters, as
/// each reader sees them in the fonts of their computer.
const BARS: (u32, u32) = (166, 198);
const NOTE: &str = "Shorter is better. Windows 11, Ryzen 7 5700X.";
const ROW: u32 = 27;
const BAR: u32 = 15;

/// 3675 is 3,675.
fn number(value: u32) -> String {
    match (value / 1000, value % 1000) {
        (0, rest) => rest.to_string(),
        (thousands, rest) => format!("{thousands},{rest:03}"),
    }
}

/// Square where it starts and round where it ends.
fn bar(x: u32, y: u32, width: f32, color: &str) -> String {
    let round = width.min(4.0);
    let (straight, side) = (width - round, BAR as f32 - 2.0 * round);
    format!(
        r#"<path fill="{color}" d="M{x} {y}h{straight:.1}a{round:.1} {round:.1} 0 0 1 {round:.1} {round:.1}v{side:.1}a{round:.1} {round:.1} 0 0 1 -{round:.1} {round:.1}h-{straight:.1}z"/>"#
    )
}

fn picture(colors: &Colors) -> String {
    let height = PANEL.1 * 2 + GAP;
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}" viewBox="0 0 {WIDTH} {height}" font-family="-apple-system, 'Segoe UI', 'Noto Sans', Helvetica, Arial, sans-serif" font-size="14">"#
    );
    let (ink, soft) = (colors.ink, colors.soft);
    for (n, panel) in PANELS.iter().enumerate() {
        let (x, y) = (n as u32 % 2 * (PANEL.0 + GAP), n as u32 / 2 * (PANEL.1 + GAP / 2));
        let _ = write!(
            svg,
            "\n<text x=\"{x}\" y=\"{}\" fill=\"{ink}\" font-size=\"17\" font-weight=\"600\">{}</text>\
             \n<text x=\"{x}\" y=\"{}\" fill=\"{soft}\" font-size=\"13\">{}</text>",
            y + 17,
            panel.title,
            y + 37,
            panel.about
        );
        let (left, top) = (x + BARS.0, y + 52);
        let most = *panel.values.iter().max().expect("there are values") as f32;
        for (row, (program, value)) in PROGRAMS.iter().zip(panel.values).enumerate() {
            let top = top + row as u32 * ROW;
            let (bar_color, name_color, weight) = match row {
                0 => (colors.ours, ink, 600),
                _ => (colors.others, soft, 400),
            };
            let width = (value as f32 / most * BARS.1 as f32).max(2.0);
            let _ = write!(
                svg,
                "\n<text x=\"{}\" y=\"{}\" fill=\"{name_color}\" font-weight=\"{weight}\" text-anchor=\"end\">{program}</text>\
                 \n{}\
                 \n<text x=\"{:.1}\" y=\"{}\" fill=\"{ink}\" font-weight=\"{weight}\">{}</text>",
                left - 10,
                top + 17,
                bar(left, top + 5, width, bar_color),
                left as f32 + width + 8.0,
                top + 17,
                number(value)
            );
        }
        let bottom = top + PROGRAMS.len() as u32 * ROW;
        let _ = write!(
            svg,
            "\n<path stroke=\"{}\" d=\"M{left}.5 {top}V{}\"/>",
            colors.axis, bottom
        );
    }
    let _ = write!(
        svg,
        "\n<text y=\"{}\" fill=\"{soft}\" font-size=\"13\">{NOTE}</text>\n</svg>\n",
        height - 6
    );
    svg
}

fn main() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets");
    for colors in &COLORS {
        let path = format!("{folder}/comparison-{}.svg", colors.name);
        fs::write(&path, picture(colors)).unwrap_or_else(|error| panic!("{path}: {error}"));
    }
}
