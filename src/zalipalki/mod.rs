//! Движок «Залипалок»: квадратные анимационные сцены, которые накладываются
//! поверх нарезки видео.

#![allow(dead_code)]

pub mod export;
pub mod render;
pub mod sim;

use sim::{Kind, Params, Rng};
use std::io::Cursor;
use std::time::Duration;

pub const PRESET_COUNT: usize = 2;

#[derive(Clone, Copy)]
pub struct Preset {
    pub kind: Kind,
    pub title: &'static str,
    pub palette: usize,
}

/// Один кадр анимированного превью пресета.
pub struct GifFrame {
    pub rgba: Vec<u8>,
    pub delay: Duration,
}

pub const PRESETS: [Preset; PRESET_COUNT] = [
    Preset {
        kind: Kind::Dome,
        title: "Купол",
        palette: 0,
    },
    Preset {
        kind: Kind::Coil,
        title: "Побег из колец",
        palette: 3,
    },
];

pub fn preset_index(kind: Kind) -> usize {
    PRESETS
        .iter()
        .position(|preset| preset.kind == kind)
        .unwrap_or(0)
}

pub fn preset(kind: Kind) -> Preset {
    PRESETS[preset_index(kind)]
}

pub fn still_image(kind: Kind) -> &'static [u8] {
    match kind {
        Kind::Dome => include_bytes!("../../assets/Scena1.png"),
        Kind::Coil => include_bytes!("../../assets/Scena2.png"),
    }
}

pub fn gif_bytes(kind: Kind) -> &'static [u8] {
    match kind {
        Kind::Dome => include_bytes!("../../assets/Scena1_preview.gif"),
        Kind::Coil => include_bytes!("../../assets/Scena2_preview.gif"),
    }
}

/// Декодирует GIF-превью пресета и уменьшает кадры до размера миниатюры.
pub fn decode_gif(kind: Kind, size: u32) -> Result<Vec<GifFrame>, String> {
    use image::AnimationDecoder;

    let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(gif_bytes(kind)))
        .map_err(|error| format!("Не удалось открыть GIF пресета: {error}"))?;
    let frames = decoder
        .into_frames()
        .collect_frames()
        .map_err(|error| format!("Не удалось декодировать GIF пресета: {error}"))?;
    let mut decoded = Vec::with_capacity(frames.len());
    for frame in frames {
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let delay_ms = if denominator == 0 {
            100
        } else {
            (numerator / denominator).max(20)
        };
        let buffer = frame.into_buffer();
        let (width, height) = buffer.dimensions();
        let rgba = if width == size && height == size {
            buffer.into_raw()
        } else {
            image::imageops::resize(&buffer, size, size, image::imageops::FilterType::Triangle)
                .into_raw()
        };
        decoded.push(GifFrame {
            rgba,
            delay: Duration::from_millis(delay_ms as u64),
        });
    }
    Ok(decoded)
}

pub fn default_params(kind: Kind) -> Params {
    Params::defaults(kind)
}

/// Детерминированное, но разное зерно для каждого проигрывания залипалки.
/// Благодаря ему одинаковые настройки в разных повторах всё равно
/// выглядят немного по-разному.
pub fn run_seed(kind: Kind, part: usize, run: usize) -> u64 {
    let mut value = 0x9E37_79B9_7F4A_7C15u64;
    value ^= (kind as u64).wrapping_mul(0xD1B5_4A32_D192_ED03);
    value ^= (part as u64 + 1).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    value ^= (run as u64 + 1).wrapping_mul(0x1656_67B1_9E37_79F9);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (value ^ (value >> 31)).max(1)
}

pub fn randomize_params(params: &mut Params, kind: Kind, rng: &mut Rng) {
    let (count_min, count_max) = kind.count_range();
    params.count =
        (count_min as f32 + (count_max - count_min) as f32 * rng.range(0.12, 0.85)) as u32;
    match kind {
        Kind::Dome => {
            params.size = rng.range(4.0, 11.0);
            params.swirl = 0.0;
            params.gap = 1.0;
        }
        Kind::Coil => {
            params.size = 20.0;
            params.swirl = 0.65;
            params.gap = rng.range(0.5, 1.0);
        }
    }
    params.gravity = rng.range(400.0, 1800.0);
    params.bounce = 0.92;
    params.speed = rng.range(0.6, 1.6);
    params.trail = rng.range(0.15, 0.9);
    params.restart_secs = [30, 60, 90, 120][rng.range(0.0, 4.0) as usize];
}
