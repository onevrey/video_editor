//! Рендер квадратного ролика «Залипалки» во временный mp4.
//! Кадры рисуются программно и отправляются в FFmpeg через stdin.

use super::render::Renderer;
use super::sim::{background_tint, Kind, Params, Sim, SQUARE_VIEW_TOP};
use crate::process::hidden_command;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Синхронно рендерит квадратный ролик заданной длительности.
pub fn render_clip(
    out_path: &Path,
    kind: Kind,
    params: Params,
    palette: usize,
    size: u32,
    fps: u32,
    seconds: f64,
    on_progress: &mut dyn FnMut(f32),
) -> Result<(), String> {
    if size == 0 || size % 2 != 0 {
        return Err("Размер залипалки должен быть чётным".to_owned());
    }
    let fps = fps.clamp(1, 120);
    let total = ((seconds.max(0.0) * fps as f64).ceil() as u64).clamp(1, u32::MAX as u64) as u32;

    if let Some(dir) = out_path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("Не удалось создать папку залипалки: {error}"))?;
    }

    let mut sim = Sim::new(kind, params, palette, None);
    let mut renderer = Renderer::new_cropped(
        size as usize,
        size as usize,
        background_tint(kind, palette),
        SQUARE_VIEW_TOP,
    );
    let mut rgba = vec![0u8; size as usize * size as usize * 4];

    let mut child = hidden_command("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{size}x{size}"),
            "-framerate",
            &fps.to_string(),
            "-i",
            "pipe:0",
            "-an",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(out_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Не удалось запустить FFmpeg для залипалки: {error}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Не удалось открыть поток FFmpeg для залипалки".to_owned())?;

    let mut error = None;
    for frame in 0..total {
        renderer.begin(sim.p.trail);
        sim.draw(&mut renderer);
        renderer.to_rgba(&mut rgba);
        if let Err(write_error) = stdin.write_all(&rgba) {
            error = Some(format!("Ошибка записи кадров залипалки: {write_error}"));
            break;
        }
        on_progress((frame + 1) as f32 / total as f32);
        sim.step(1.0 / fps as f32);
    }
    drop(stdin);

    if let Some(error) = error {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(out_path);
        return Err(error);
    }

    let output = child
        .wait_with_output()
        .map_err(|error| format!("Не удалось дождаться FFmpeg залипалки: {error}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(out_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "FFmpeg не смог собрать залипалку: {}",
            stderr.trim()
        ));
    }
    on_progress(1.0);
    Ok(())
}
