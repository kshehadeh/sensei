//! Renders help-site screenshots from the real workspace draw path.

use super::{
    Workspace, draw,
    feature::Feature,
    notes,
    recording::RecordingTab,
    secrets::{self, SecretsTab},
};
use crate::{catalog::Catalog, transcription::Segment};
use ab_glyph::{Font, FontArc, PxScale, point};
use anyhow::{Context, Result, bail};
use chrono::{TimeZone, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use image::{Rgba, RgbaImage};
use ratatui::{
    Terminal,
    backend::TestBackend,
    style::{Color, Modifier},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use unicode_width::UnicodeWidthStr;

const WIDTH: u16 = 100;
const HEIGHT: u16 = 36;
const CELL_W: u32 = 9;
const CELL_H: u32 = 18;

struct Scene {
    name: &'static str,
    _keep: tempfile::TempDir,
    tab: RecordingTab,
    /// Tick until a capture banner is showing.
    capturing: bool,
}

pub(crate) fn render(dir: &Path) -> Result<()> {
    // The theme is chosen once, from the environment, before the first draw.
    // This process is still single-threaded here.
    unsafe {
        std::env::remove_var("NO_COLOR");
        std::env::set_var("TERM", "xterm-256color");
    }
    let font = load_font()?;
    let recording = recording_scenes()?;
    for scene in recording {
        let capturing = scene.capturing;
        let path = dir.join("recording").join(format!("{}.png", scene.name));
        let mut features: Vec<Box<dyn Feature>> =
            vec![Box::new(scene.tab), Box::new(SecretsTab::new(None))];
        let _keep = scene._keep;
        paint(&mut features, 0, capturing, &font, &path)?;
        drop(_keep);
    }
    let _ = std::fs::remove_dir_all(recordings_dir()?);
    for (name, tab) in secrets::screenshot_scenes()? {
        let path = dir.join("secrets").join(format!("{name}.png"));
        let (keep, recording) = empty_recording()?;
        let mut features: Vec<Box<dyn Feature>> = vec![Box::new(recording), Box::new(tab)];
        paint(&mut features, 1, false, &font, &path)?;
        drop(keep);
    }
    for (name, tab) in notes::fixtures::scenes() {
        let path = dir.join("notes").join(format!("{name}.png"));
        let (_keep, recording) = empty_recording()?;
        let mut features: Vec<Box<dyn Feature>> = vec![
            Box::new(recording),
            Box::new(SecretsTab::new(None)),
            Box::new(tab),
        ];
        paint(&mut features, 2, false, &font, &path)?;
    }
    Ok(())
}

fn empty_recording() -> Result<(tempfile::TempDir, RecordingTab)> {
    let dir = tempfile::tempdir()?;
    let catalog = Catalog::open_for_tests(&dir.path().join("sensei.db"))?;
    Ok((dir, RecordingTab::for_shots(catalog)))
}

fn recording_scenes() -> Result<Vec<Scene>> {
    let mut scenes = vec![
        library(false, "library")?,
        library(false, "sources")?,
        library(true, "transcript")?,
        library(false, "capture")?,
    ];
    press(&mut scenes[1].tab, KeyCode::Char('n'))?;
    press(&mut scenes[2].tab, KeyCode::Char('t'))?;
    scenes[3].tab.record_for_tests();
    scenes[3].capturing = true;
    Ok(scenes)
}

fn library(with_transcript: bool, name: &'static str) -> Result<Scene> {
    let dir = tempfile::tempdir()?;
    let mut catalog = Catalog::open_for_tests(&dir.path().join("sensei.db"))?;
    let audio = recordings_dir()?;
    let standup = write_recording(
        &mut catalog,
        &audio,
        Take {
            file_name: "sensei-2026-12-10-093000.wav",
            started: when(12, 10, 14),
            source: "system + microphone",
            partial: false,
            name: Some("Weekly standup"),
            seconds: 25 * 60 + 20,
        },
    )?;
    catalog.set_metadata(standup, "project", "sensei")?;
    catalog.set_metadata(standup, "topic", "weekly standup")?;
    if with_transcript {
        catalog.save_transcript(
            standup,
            &[
                Segment {
                    start: 0.0,
                    end: 4.2,
                    text: "Let's start with the recording library.".into(),
                },
                Segment {
                    start: 4.2,
                    end: 11.0,
                    text: "Secrets stay in 1Password, and the other computer pulls them.".into(),
                },
                Segment {
                    start: 11.0,
                    end: 16.4,
                    text: "I'll open the transcript once this is saved.".into(),
                },
            ],
        )?;
    }
    write_recording(
        &mut catalog,
        &audio,
        Take {
            file_name: "sensei-2026-12-09-161500.wav",
            started: when(12, 9, 16),
            source: "microphone",
            partial: false,
            name: Some("Mic check"),
            seconds: 42,
        },
    )?;
    write_recording(
        &mut catalog,
        &audio,
        Take {
            file_name: "sensei-2026-12-08-111500.wav",
            started: when(12, 8, 16),
            source: "system",
            partial: false,
            name: None,
            seconds: 3 * 60 + 5,
        },
    )?;
    write_recording(
        &mut catalog,
        &audio,
        Take {
            file_name: "sensei-2026-12-05-140000.wav",
            started: when(12, 5, 19),
            source: "system + microphone",
            partial: true,
            name: Some("Interview take"),
            seconds: 12 * 60 + 8,
        },
    )?;
    let mut tab = RecordingTab::for_shots(catalog);
    tab.reload_shots()?;
    Ok(Scene {
        name,
        _keep: dir,
        tab,
        capturing: false,
    })
}

fn recordings_dir() -> Result<PathBuf> {
    let dir = PathBuf::from("/tmp/sensei-recordings");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

struct Take<'a> {
    file_name: &'a str,
    started: chrono::DateTime<Utc>,
    source: &'a str,
    partial: bool,
    name: Option<&'a str>,
    seconds: u32,
}

fn write_recording(catalog: &mut Catalog, dir: &Path, take: Take<'_>) -> Result<i64> {
    let path = dir.join(take.file_name);
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 1_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for _ in 0..(1_000 * take.seconds) {
        writer.write_sample(0_i16)?;
    }
    writer.finalize()?;
    catalog.captured(&path, take.started, take.source, take.partial, take.name)
}

fn when(month: u32, day: u32, hour: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, hour, 15, 0).unwrap()
}

fn press(tab: &mut RecordingTab, code: KeyCode) -> Result<()> {
    tab.key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn paint(
    features: &mut Vec<Box<dyn Feature>>,
    selected: usize,
    capturing: bool,
    font: &FontArc,
    path: &Path,
) -> Result<()> {
    let mut workspace = Workspace::new(std::mem::take(features));
    workspace.select(selected);
    if capturing {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            workspace.tick()?;
            if std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    } else {
        workspace.tick()?;
    }
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, HEIGHT))?;
    terminal.draw(|frame| draw(frame, &mut workspace))?;
    let image = rasterize(terminal.backend().buffer(), font);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    image
        .save(path)
        .with_context(|| format!("Cannot write {}", path.display()))?;
    Ok(())
}

fn load_font() -> Result<FontArc> {
    let mut paths = Vec::new();
    if let Some(path) = std::env::var_os("SENSEI_SCREENSHOT_FONT") {
        paths.push(PathBuf::from(path));
    }
    paths.extend([
        PathBuf::from("/System/Library/Fonts/SFNSMono.ttf"),
        PathBuf::from("/System/Library/Fonts/Supplemental/Andale Mono.ttf"),
        PathBuf::from("/System/Library/Fonts/Menlo.ttc"),
    ]);
    let mut errors = Vec::new();
    for path in &paths {
        match std::fs::read(path) {
            Ok(bytes) => match FontArc::try_from_vec(bytes) {
                Ok(font) => return Ok(font),
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            },
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    bail!("Cannot load a monospace font:\n{}", errors.join("\n"))
}

fn rasterize(buffer: &ratatui::buffer::Buffer, font: &FontArc) -> RgbaImage {
    let width = u32::from(buffer.area.width) * CELL_W;
    let height = u32::from(buffer.area.height) * CELL_H;
    let mut image = RgbaImage::from_pixel(width, height, Rgba([0, 0, 0, 255]));
    let scale = PxScale::from(15.0);
    let ascent = font.ascent_unscaled() * scale.y / font.height_unscaled();
    let mut y = 0;
    while y < buffer.area.height {
        let mut x = 0;
        while x < buffer.area.width {
            let cell = &buffer[(x, y)];
            let symbol = cell.symbol();
            let columns = UnicodeWidthStr::width(symbol).max(1) as u16;
            let span = columns.min(buffer.area.width - x);
            let (fg, bg) = colors(cell.style());
            fill(
                &mut image,
                u32::from(x) * CELL_W,
                u32::from(y) * CELL_H,
                u32::from(span) * CELL_W,
                CELL_H,
                bg,
            );
            if !symbol.trim().is_empty() {
                let pen = Pen {
                    font,
                    scale,
                    ascent,
                };
                let mut cursor = u32::from(x) * CELL_W;
                for ch in symbol.chars() {
                    cursor += draw_char(&mut image, &pen, cursor, u32::from(y) * CELL_H, ch, fg);
                }
            }
            x += span;
        }
        y += 1;
    }
    image
}

fn fill(image: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, color: Rgba<u8>) {
    for py in y..y.saturating_add(h).min(image.height()) {
        for px in x..x.saturating_add(w).min(image.width()) {
            image.put_pixel(px, py, color);
        }
    }
}

struct Pen<'a> {
    font: &'a FontArc,
    scale: PxScale,
    ascent: f32,
}

fn draw_char(
    image: &mut RgbaImage,
    pen: &Pen<'_>,
    x: u32,
    y: u32,
    ch: char,
    color: Rgba<u8>,
) -> u32 {
    let glyph = pen
        .font
        .glyph_id(ch)
        .with_scale_and_position(pen.scale, point(x as f32, y as f32 + pen.ascent));
    if let Some(outlined) = pen.font.outline_glyph(glyph) {
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, coverage| {
            let px = bounds.min.x as i32 + gx as i32;
            let py = bounds.min.y as i32 + gy as i32;
            if px >= 0 && py >= 0 {
                let (px, py) = (px as u32, py as u32);
                if px < image.width() && py < image.height() {
                    let dest = *image.get_pixel(px, py);
                    image.put_pixel(px, py, blend(dest, color, coverage));
                }
            }
        });
    }
    CELL_W
}

fn blend(dest: Rgba<u8>, src: Rgba<u8>, coverage: f32) -> Rgba<u8> {
    let coverage = coverage.clamp(0.0, 1.0);
    let mix = |from: u8, to: u8| (from as f32 * (1.0 - coverage) + to as f32 * coverage) as u8;
    Rgba([
        mix(dest[0], src[0]),
        mix(dest[1], src[1]),
        mix(dest[2], src[2]),
        255,
    ])
}

fn colors(style: ratatui::style::Style) -> (Rgba<u8>, Rgba<u8>) {
    let mut fg = rgb(style.fg.unwrap_or(Color::Reset), false);
    let mut bg = rgb(style.bg.unwrap_or(Color::Reset), true);
    if style.add_modifier.contains(Modifier::REVERSED) {
        std::mem::swap(&mut fg, &mut bg);
    }
    if style.add_modifier.contains(Modifier::DIM) {
        fg = Rgba([
            (fg[0] as f32 * 0.65) as u8,
            (fg[1] as f32 * 0.65) as u8,
            (fg[2] as f32 * 0.65) as u8,
            255,
        ]);
    }
    (fg, bg)
}

fn rgb(color: Color, background: bool) -> Rgba<u8> {
    let channels = match color {
        Color::Reset => {
            if background {
                [0, 0, 0]
            } else {
                [201, 214, 204]
            }
        }
        Color::Black => [0, 0, 0],
        Color::Red => [248, 113, 113],
        Color::Green => [74, 222, 128],
        Color::Yellow => [251, 191, 36],
        Color::Blue => [96, 165, 250],
        Color::Magenta => [232, 121, 249],
        Color::Cyan => [103, 232, 249],
        Color::Gray => [156, 163, 175],
        Color::DarkGray => [111, 132, 117],
        Color::LightRed => [252, 165, 165],
        Color::LightGreen => [134, 239, 172],
        Color::LightYellow => [253, 224, 71],
        Color::LightBlue => [147, 197, 253],
        Color::LightMagenta => [244, 114, 182],
        Color::LightCyan => [165, 243, 252],
        Color::White => [244, 244, 245],
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Indexed(index) => return rgb(indexed(index), background),
    };
    Rgba([channels[0], channels[1], channels[2], 255])
}

fn indexed(index: u8) -> Color {
    match index {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        7 => Color::Gray,
        8 => Color::DarkGray,
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        15 => Color::White,
        _ => Color::Gray,
    }
}
