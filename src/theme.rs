//! Color themes. The theme paints ccdeck's chrome and also the embedded terminals: default
//! foreground/background and the 16 ANSI colors that shells and Claude Code's ANSI theme use.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use ratatui::style::Color;

use crate::bridge::home;

pub struct Theme {
    pub name: &'static str,
    pub light: bool,
    /// App background, visible in the gaps between panes.
    pub crust: Color,
    /// Sidebar, info panel and popups.
    pub panel: Color,
    /// Claude pane background: the brightest surface, the main stage.
    pub claude_bg: Color,
    /// Shell pane background: darker, like a console well.
    pub shell_bg: Color,
    /// Selection and inactive label chips.
    pub surface: Color,
    /// Borders of unfocused panes.
    pub border: Color,
    pub muted: Color,
    pub fg: Color,
    /// Text drawn on top of accent-colored chips.
    pub on_accent: Color,
    /// Focus color of sidebar, info and popups.
    pub accent: Color,
    /// Section titles.
    pub title: Color,
    /// Claude pane accent (label + focused border).
    pub claude: Color,
    /// Shell pane accent (label + focused border).
    pub shell: Color,
    pub ok: Color,
    pub warn: Color,
    pub err: Color,
    pub info: Color,
    /// ANSI 0–15 for the embedded terminals; None keeps the outer terminal's palette.
    pub ansi: Option<[Color; 16]>,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const fn ansi(c: [u32; 16]) -> Option<[Color; 16]> {
    Some([
        rgb(c[0]), rgb(c[1]), rgb(c[2]), rgb(c[3]), rgb(c[4]), rgb(c[5]), rgb(c[6]), rgb(c[7]),
        rgb(c[8]), rgb(c[9]), rgb(c[10]), rgb(c[11]), rgb(c[12]), rgb(c[13]), rgb(c[14]), rgb(c[15]),
    ])
}

pub static THEMES: &[Theme] = &[
    Theme {
        name: "Tokyo Night",
        light: false,
        crust: rgb(0x0f0f14),
        panel: rgb(0x1a1b26),
        claude_bg: rgb(0x1f2335),
        shell_bg: rgb(0x16161e),
        surface: rgb(0x292e42),
        border: rgb(0x3b4261),
        muted: rgb(0x565f89),
        fg: rgb(0xc0caf5),
        on_accent: rgb(0x16161e),
        accent: rgb(0x7aa2f7),
        title: rgb(0xbb9af7),
        claude: rgb(0xff9e64),
        shell: rgb(0x9ece6a),
        ok: rgb(0x9ece6a),
        warn: rgb(0xe0af68),
        err: rgb(0xf7768e),
        info: rgb(0x7dcfff),
        ansi: ansi([
            0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
            0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
        ]),
    },
    Theme {
        name: "Catppuccin Mocha",
        light: false,
        crust: rgb(0x11111b),
        panel: rgb(0x181825),
        claude_bg: rgb(0x1e1e2e),
        shell_bg: rgb(0x151521),
        surface: rgb(0x313244),
        border: rgb(0x45475a),
        muted: rgb(0x7f849c),
        fg: rgb(0xcdd6f4),
        on_accent: rgb(0x11111b),
        accent: rgb(0x89b4fa),
        title: rgb(0xcba6f7),
        claude: rgb(0xfab387),
        shell: rgb(0xa6e3a1),
        ok: rgb(0xa6e3a1),
        warn: rgb(0xf9e2af),
        err: rgb(0xf38ba8),
        info: rgb(0x89dceb),
        ansi: ansi([
            0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
            0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
        ]),
    },
    Theme {
        name: "Catppuccin Latte",
        light: true,
        crust: rgb(0xdce0e8),
        panel: rgb(0xe6e9ef),
        claude_bg: rgb(0xeff1f5),
        shell_bg: rgb(0xe3e6ed),
        surface: rgb(0xccd0da),
        border: rgb(0xbcc0cc),
        muted: rgb(0x8c8fa1),
        fg: rgb(0x4c4f69),
        on_accent: rgb(0xeff1f5),
        accent: rgb(0x1e66f5),
        title: rgb(0x8839ef),
        claude: rgb(0xfe640b),
        shell: rgb(0x40a02b),
        ok: rgb(0x40a02b),
        warn: rgb(0xdf8e1d),
        err: rgb(0xd20f39),
        info: rgb(0x04a5e5),
        ansi: ansi([
            0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
            0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
        ]),
    },
    Theme {
        name: "Gruvbox Dark",
        light: false,
        crust: rgb(0x121212),
        panel: rgb(0x1d2021),
        claude_bg: rgb(0x282828),
        shell_bg: rgb(0x1a1a1a),
        surface: rgb(0x3c3836),
        border: rgb(0x504945),
        muted: rgb(0x928374),
        fg: rgb(0xebdbb2),
        on_accent: rgb(0x1d2021),
        accent: rgb(0x83a598),
        title: rgb(0xd3869b),
        claude: rgb(0xfe8019),
        shell: rgb(0xb8bb26),
        ok: rgb(0xb8bb26),
        warn: rgb(0xfabd2f),
        err: rgb(0xfb4934),
        info: rgb(0x8ec07c),
        ansi: ansi([
            0x282828, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
            0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
        ]),
    },
    Theme {
        name: "Nord",
        light: false,
        crust: rgb(0x1f232b),
        panel: rgb(0x292e39),
        claude_bg: rgb(0x2e3440),
        shell_bg: rgb(0x252a33),
        surface: rgb(0x3b4252),
        border: rgb(0x434c5e),
        muted: rgb(0x616e88),
        fg: rgb(0xd8dee9),
        on_accent: rgb(0x2e3440),
        accent: rgb(0x88c0d0),
        title: rgb(0xb48ead),
        claude: rgb(0xd08770),
        shell: rgb(0xa3be8c),
        ok: rgb(0xa3be8c),
        warn: rgb(0xebcb8b),
        err: rgb(0xbf616a),
        info: rgb(0x8fbcbb),
        ansi: ansi([
            0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
            0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
        ]),
    },
    Theme {
        name: "Rosé Pine",
        light: false,
        crust: rgb(0x100e17),
        panel: rgb(0x191724),
        claude_bg: rgb(0x1f1d2e),
        shell_bg: rgb(0x16141f),
        surface: rgb(0x26233a),
        border: rgb(0x403d52),
        muted: rgb(0x6e6a86),
        fg: rgb(0xe0def4),
        on_accent: rgb(0x191724),
        accent: rgb(0xc4a7e7),
        title: rgb(0xf6c177),
        claude: rgb(0xebbcba),
        shell: rgb(0x9ccfd8),
        ok: rgb(0x9ccfd8),
        warn: rgb(0xf6c177),
        err: rgb(0xeb6f92),
        info: rgb(0x9ccfd8),
        ansi: ansi([
            0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
        ]),
    },
    Theme {
        name: "Kanagawa",
        light: false,
        crust: rgb(0x121218),
        panel: rgb(0x1a1a22),
        claude_bg: rgb(0x1f1f28),
        shell_bg: rgb(0x16161d),
        surface: rgb(0x2a2a37),
        border: rgb(0x363646),
        muted: rgb(0x727169),
        fg: rgb(0xdcd7ba),
        on_accent: rgb(0x16161d),
        accent: rgb(0x7e9cd8),
        title: rgb(0x957fb8),
        claude: rgb(0xffa066),
        shell: rgb(0x98bb6c),
        ok: rgb(0x98bb6c),
        warn: rgb(0xe6c384),
        err: rgb(0xe46876),
        info: rgb(0x7fb4ca),
        ansi: ansi([
            0x16161d, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
            0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
        ]),
    },
    Theme {
        name: "Everforest",
        light: false,
        crust: rgb(0x1b2023),
        panel: rgb(0x272f34),
        claude_bg: rgb(0x2d353b),
        shell_bg: rgb(0x232a2e),
        surface: rgb(0x343f44),
        border: rgb(0x475258),
        muted: rgb(0x859289),
        fg: rgb(0xd3c6aa),
        on_accent: rgb(0x232a2e),
        accent: rgb(0x7fbbb3),
        title: rgb(0xd699b6),
        claude: rgb(0xe69875),
        shell: rgb(0xa7c080),
        ok: rgb(0xa7c080),
        warn: rgb(0xdbbc7f),
        err: rgb(0xe67e80),
        info: rgb(0x83c092),
        ansi: ansi([
            0x343f44, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0x859289,
            0x475258, 0xe67e80, 0xa7c080, 0xdbbc7f, 0x7fbbb3, 0xd699b6, 0x83c092, 0xd3c6aa,
        ]),
    },
    Theme {
        name: "Monokai Pro",
        light: false,
        crust: rgb(0x131213),
        panel: rgb(0x221f22),
        claude_bg: rgb(0x2d2a2e),
        shell_bg: rgb(0x19181a),
        surface: rgb(0x403e41),
        border: rgb(0x5b595c),
        muted: rgb(0x939293),
        fg: rgb(0xfcfcfa),
        on_accent: rgb(0x19181a),
        accent: rgb(0x78dce8),
        title: rgb(0xab9df2),
        claude: rgb(0xfc9867),
        shell: rgb(0xa9dc76),
        ok: rgb(0xa9dc76),
        warn: rgb(0xffd866),
        err: rgb(0xff6188),
        info: rgb(0x78dce8),
        ansi: ansi([
            0x403e41, 0xff6188, 0xa9dc76, 0xffd866, 0xfc9867, 0xab9df2, 0x78dce8, 0xfcfcfa,
            0x727072, 0xff6188, 0xa9dc76, 0xffd866, 0xfc9867, 0xab9df2, 0x78dce8, 0xfcfcfa,
        ]),
    },
    Theme {
        name: "Dracula",
        light: false,
        crust: rgb(0x16171d),
        panel: rgb(0x21222c),
        claude_bg: rgb(0x282a36),
        shell_bg: rgb(0x1d1e27),
        surface: rgb(0x44475a),
        border: rgb(0x4d5066),
        muted: rgb(0x6272a4),
        fg: rgb(0xf8f8f2),
        on_accent: rgb(0x21222c),
        accent: rgb(0xbd93f9),
        title: rgb(0xff79c6),
        claude: rgb(0xffb86c),
        shell: rgb(0x50fa7b),
        ok: rgb(0x50fa7b),
        warn: rgb(0xf1fa8c),
        err: rgb(0xff5555),
        info: rgb(0x8be9fd),
        ansi: ansi([
            0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
            0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
        ]),
    },
    Theme {
        name: "Terminal",
        light: false,
        crust: Color::Reset,
        panel: Color::Reset,
        claude_bg: Color::Reset,
        shell_bg: Color::Reset,
        surface: Color::Indexed(0),
        border: Color::Indexed(8),
        muted: Color::Indexed(8),
        fg: Color::Reset,
        on_accent: Color::Indexed(0),
        accent: Color::Indexed(4),
        title: Color::Indexed(5),
        claude: Color::Indexed(3),
        shell: Color::Indexed(2),
        ok: Color::Indexed(2),
        warn: Color::Indexed(3),
        err: Color::Indexed(1),
        info: Color::Indexed(6),
        ansi: None,
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn current() -> &'static Theme {
    &THEMES[index()]
}

pub fn index() -> usize {
    CURRENT.load(Ordering::Relaxed).min(THEMES.len() - 1)
}

pub fn set(i: usize) {
    CURRENT.store(i.min(THEMES.len() - 1), Ordering::Relaxed);
}

fn config_path() -> PathBuf {
    home().join(".config/ccdeck/theme")
}

fn normalize(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>().replace('é', "e")
}

pub fn by_name(name: &str) -> Option<usize> {
    let want = normalize(name);
    THEMES.iter().position(|t| normalize(t.name) == want)
}

/// Apply the theme saved in `~/.config/ccdeck/theme`, if any.
pub fn load() {
    if let Some(i) = fs::read_to_string(config_path()).ok().and_then(|s| by_name(s.trim())) {
        set(i);
    }
}

pub fn save() {
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(path, format!("{}\n", current().name));
}

/// RGB answer for apps that query the palette (OSC 4 / 10 / 11).
pub fn query_rgb(index: usize) -> (u8, u8, u8) {
    let t = current();
    let pick = |c: Color, fallback: (u8, u8, u8)| match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => fallback,
    };
    match index {
        0..=15 => match t.ansi {
            Some(a) => pick(a[index], (0x80, 0x80, 0x80)),
            None => pick(THEMES[0].ansi.unwrap()[index], (0x80, 0x80, 0x80)),
        },
        257 => pick(t.claude_bg, (0x1a, 0x1b, 0x26)), // background
        _ => pick(t.fg, (0xc0, 0xca, 0xf5)),         // foreground, cursor, ...
    }
}
